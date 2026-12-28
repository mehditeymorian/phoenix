//! Reads profiles and works out what they say: pprof (Go and many others), V8's .cpuprofile (Node),
//! folded stacks (Python, perf, and flame graph tools) and macOS `sample` reports.
use anyhow::{Context, Result, bail, ensure};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Function {
    pub name: String,
    pub file: String,
    /// Where it starts, counted from 1; 0 when unknown.
    pub line: u32,
}

#[derive(Debug, Clone)]
pub struct Sample {
    /// (function, line being run), outermost first.
    pub stack: Vec<(u32, u32)>,
    pub values: Vec<i64>,
}

/// What a profile can measure: a name and a unit, such as `cpu` in `nanoseconds`.
#[derive(Debug, Clone, PartialEq)]
pub struct Measure {
    pub name: String,
    pub unit: String,
}

#[derive(Debug, Clone, Default)]
pub struct Profile {
    pub measures: Vec<Measure>,
    pub functions: Vec<Function>,
    pub samples: Vec<Sample>,
}

/// A box of the flame graph.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub function: u32,
    pub depth: usize,
    /// In the measure's unit, from the left.
    pub start: i64,
    pub total: i64,
    pub own: i64,
    pub parent: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub function: u32,
    pub own: i64,
    pub total: i64,
}

struct Wire<'a>(&'a [u8]);

/// One protobuf field: its number, and a number or bytes.
enum Field<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

impl<'a> Wire<'a> {
    fn varint(&mut self) -> Result<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let (byte, rest) = self.0.split_first().context("the profile is cut short")?;
            self.0 = rest;
            value |= ((byte & 127) as u64) << shift;
            if byte & 128 == 0 {
                return Ok(value);
            }
        }
        bail!("not a pprof file")
    }

    fn next(&mut self) -> Result<Option<(u64, Field<'a>)>> {
        if self.0.is_empty() {
            return Ok(None);
        }
        let tag = self.varint()?;
        let field = match tag & 7 {
            0 => Field::Number(self.varint()?),
            2 => {
                let length = self.varint()? as usize;
                ensure!(length <= self.0.len(), "the profile is cut short");
                let (bytes, rest) = self.0.split_at(length);
                self.0 = rest;
                Field::Bytes(bytes)
            }
            kind @ (1 | 5) => {
                let length = if kind == 1 { 8 } else { 4 };
                ensure!(length <= self.0.len(), "the profile is cut short");
                self.0 = &self.0[length..];
                Field::Number(0)
            }
            _ => bail!("not a pprof file"),
        };
        Ok(Some((tag >> 3, field)))
    }
}

/// Numbers that may be packed together or come one at a time.
fn numbers(field: Field, out: &mut Vec<u64>) -> Result<()> {
    match field {
        Field::Number(n) => out.push(n),
        Field::Bytes(bytes) => {
            let mut wire = Wire(bytes);
            while !wire.0.is_empty() {
                out.push(wire.varint()?);
            }
        }
    }
    Ok(())
}

fn read_pprof(bytes: &[u8]) -> Result<Profile> {
    let (mut kinds, mut raw_samples, mut strings) = (Vec::new(), Vec::new(), Vec::new());
    let mut locations: HashMap<u64, Vec<(u64, u32)>> = HashMap::new();
    let mut functions: HashMap<u64, (u64, u64, u32)> = HashMap::new();
    let mut wire = Wire(bytes);
    while let Some((number, field)) = wire.next()? {
        let Field::Bytes(body) = field else { continue };
        let mut inner = Wire(body);
        match number {
            1 => {
                let mut pair = [0u64; 2];
                while let Some((n, f)) = inner.next()? {
                    if let (1 | 2, Field::Number(v)) = (n, f) {
                        pair[n as usize - 1] = v;
                    }
                }
                kinds.push(pair);
            }
            2 => {
                let (mut places, mut values) = (Vec::new(), Vec::new());
                while let Some((n, f)) = inner.next()? {
                    match n {
                        1 => numbers(f, &mut places)?,
                        2 => numbers(f, &mut values)?,
                        _ => {}
                    }
                }
                raw_samples.push((places, values));
            }
            4 => {
                let (mut id, mut lines) = (0, Vec::new());
                while let Some((n, f)) = inner.next()? {
                    match (n, f) {
                        (1, Field::Number(v)) => id = v,
                        (4, Field::Bytes(line)) => {
                            let (mut wire, mut pair) = (Wire(line), (0, 0));
                            while let Some((n, f)) = wire.next()? {
                                match (n, f) {
                                    (1, Field::Number(v)) => pair.0 = v,
                                    (2, Field::Number(v)) => pair.1 = v as u32,
                                    _ => {}
                                }
                            }
                            lines.push(pair);
                        }
                        _ => {}
                    }
                }
                locations.insert(id, lines);
            }
            5 => {
                let (mut id, mut name, mut file, mut start) = (0, 0, 0, 0);
                while let Some((n, f)) = inner.next()? {
                    if let Field::Number(v) = f {
                        match n {
                            1 => id = v,
                            2 => name = v,
                            4 => file = v,
                            5 => start = v as u32,
                            _ => {}
                        }
                    }
                }
                functions.insert(id, (name, file, start));
            }
            6 => strings.push(String::from_utf8_lossy(body).into_owned()),
            _ => {}
        }
    }
    let text = |i: u64| strings.get(i as usize).cloned().unwrap_or_default();
    let mut build = Builder { profile: Profile { measures: kinds.iter().map(|k| Measure { name: text(k[0]), unit: text(k[1]) }).collect(), ..Default::default() }, known: HashMap::new() };
    ensure!(!build.profile.measures.is_empty(), "not a pprof file");
    for (places, values) in raw_samples {
        let mut stack = Vec::new();
        // Innermost first in the file, and inlined calls likewise within a place.
        for place in places.iter().rev() {
            for (function, line) in locations.get(place).into_iter().flatten().rev() {
                let (name, file, start) = functions.get(function).copied().unwrap_or_default();
                stack.push((build.function(text(name), text(file), start), *line));
            }
        }
        build.profile.samples.push(Sample { stack, values: values.into_iter().map(|v| v as i64).collect() });
    }
    Ok(build.profile)
}

#[derive(Default)]
struct Builder {
    profile: Profile,
    known: HashMap<Function, u32>,
}

impl Builder {
    fn function(&mut self, name: String, file: String, line: u32) -> u32 {
        let function = Function { name, file, line };
        if let Some(id) = self.known.get(&function) {
            return *id;
        }
        let id = self.profile.functions.len() as u32;
        self.profile.functions.push(function.clone());
        self.known.insert(function, id);
        id
    }
}

fn read_v8(text: &str) -> Result<Profile> {
    let json: serde_json::Value = serde_json::from_str(text)?;
    let nodes = json["nodes"].as_array().context("not a CPU profile")?;
    let mut build = Builder::default();
    build.profile.measures.push(Measure { name: "cpu".into(), unit: "microseconds".into() });
    let mut parents: HashMap<i64, i64> = HashMap::new();
    let mut frames: HashMap<i64, (u32, u32)> = HashMap::new();
    for node in nodes {
        let id = node["id"].as_i64().unwrap_or(0);
        let call = &node["callFrame"];
        let name = call["functionName"].as_str().filter(|n| !n.is_empty()).unwrap_or("(anonymous)").to_string();
        let file = call["url"].as_str().unwrap_or_default().trim_start_matches("file://").to_string();
        let line = (call["lineNumber"].as_i64().unwrap_or(-1) + 1).max(0) as u32;
        frames.insert(id, (build.function(name, file, line), line));
        node["children"].as_array().into_iter().flatten().filter_map(|c| c.as_i64()).for_each(|c| { parents.insert(c, id); });
    }
    let deltas = json["timeDeltas"].as_array().cloned().unwrap_or_default();
    let mut totals: BTreeMap<i64, i64> = BTreeMap::new();
    for (i, id) in json["samples"].as_array().into_iter().flatten().enumerate() {
        *totals.entry(id.as_i64().unwrap_or(0)).or_default() += deltas.get(i + 1).or(deltas.last()).and_then(|d| d.as_i64()).unwrap_or(1000).max(0);
    }
    for (id, time) in totals {
        let (mut stack, mut at) = (Vec::new(), Some(id));
        while let Some(node) = at {
            stack.extend(frames.get(&node).copied());
            at = parents.get(&node).copied();
        }
        stack.reverse();
        // Waiting is not work, and the root says nothing.
        let top = stack.last().map(|f| build.profile.functions[f.0 as usize].name.clone()).unwrap_or_default();
        if top == "(idle)" || top == "(program)" {
            continue;
        }
        stack.retain(|f| build.profile.functions[f.0 as usize].name != "(root)");
        build.profile.samples.push(Sample { stack, values: vec![time] });
    }
    Ok(build.profile)
}

/// `outer;inner (file.py:12) 34`, one stack per line.
fn read_folded(text: &str) -> Result<Profile> {
    let mut build = Builder::default();
    let mut unit = Measure { name: "samples".into(), unit: "count".into() };
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        if let Some(header) = line.strip_prefix("# ") {
            // Our own samplers say what a count is worth.
            if let Some((name, of)) = header.split_once(' ') {
                unit = Measure { name: name.into(), unit: of.into() };
            }
            continue;
        }
        let (stack, count) = line.rsplit_once(' ').context("not a list of stacks")?;
        let value: i64 = count.parse().context("not a list of stacks")?;
        let stack = stack.split(';').map(|frame| {
            let place = frame.strip_suffix(')').and_then(|f| f.rsplit_once(" (")).and_then(|(name, place)| {
                let (file, line) = place.rsplit_once(':')?;
                Some((name.to_string(), file.to_string(), line.parse::<u32>().ok()?))
            });
            match place {
                Some((name, file, line)) => (build.function(name, file, 0), line),
                None => (build.function(frame.to_string(), String::new(), 0), 0),
            }
        }).collect();
        build.profile.samples.push(Sample { stack, values: vec![value] });
    }
    ensure!(!build.profile.samples.is_empty(), "the profile is empty");
    build.profile.measures.push(unit);
    Ok(build.profile)
}

/// The call graph `sample` prints on macOS: a count and a name per line, deeper calls further in.
fn read_sample(text: &str) -> Result<Profile> {
    let graph = text.split("Call graph:").nth(1).context("no call graph")?;
    let mut build = Builder::default();
    build.profile.measures.push(Measure { name: "samples".into(), unit: "count".into() });
    // (indent, function, count, count of children)
    let mut open: Vec<(usize, u32, i64, i64)> = Vec::new();
    let close = |open: &mut Vec<(usize, u32, i64, i64)>, build: &mut Builder| {
        let Some((_, _, count, inner)) = open.last().copied() else { return };
        if count > inner {
            let stack = open.iter().map(|f| (f.1, 0)).collect();
            build.profile.samples.push(Sample { stack, values: vec![count - inner] });
        }
        open.pop();
        if let Some(parent) = open.last_mut() {
            parent.3 += count;
        }
    };
    for line in graph.lines().take_while(|l| !l.starts_with("Total number")) {
        let Some(indent) = line.find(|c: char| c.is_ascii_digit()) else { continue };
        if !line[..indent].chars().all(|c| " +!:|".contains(c)) {
            continue;
        }
        let Some((count, rest)) = line[indent..].split_once(' ') else { continue };
        let Ok(count) = count.parse::<i64>() else { continue };
        let name = rest.trim().split("  (in ").next().unwrap_or(rest).trim().to_string();
        while open.last().is_some_and(|f| f.0 >= indent) {
            close(&mut open, &mut build);
        }
        let function = build.function(name, String::new(), 0);
        open.push((indent, function, count, 0));
    }
    while !open.is_empty() {
        close(&mut open, &mut build);
    }
    ensure!(!build.profile.samples.is_empty(), "the report is empty");
    Ok(build.profile)
}

pub fn parse(bytes: &[u8]) -> Result<Profile> {
    if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut plain = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::MultiGzDecoder::new(bytes), &mut plain)?;
        return parse(&plain);
    }
    match std::str::from_utf8(bytes) {
        Ok(text) if text.trim_start().starts_with('{') => read_v8(text),
        Ok(text) if text.contains("Call graph:") => read_sample(text),
        Ok(text) if text.lines().take(5).any(|l| l.rsplit_once(' ').is_some_and(|(_, n)| n.parse::<i64>().is_ok())) => read_folded(text),
        _ => read_pprof(bytes),
    }
}

/// Everything a run left in a folder, one profile per kind. Pieces such as `cpu-1`, `cpu-2` are joined.
pub fn collect(folder: &Path) -> Result<Vec<(String, Profile)>> {
    let mut files: Vec<_> = std::fs::read_dir(folder)?.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
    files.sort();
    let mut out: Vec<(String, Profile)> = Vec::new();
    for path in files {
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
        let known = [".pb.gz", ".pprof", ".cpuprofile", ".folded", ".heapprofile"].iter().any(|e| name.ends_with(e));
        if !known {
            continue;
        }
        // A piece being written when the program ended may be cut short; the others still count.
        let Ok(mut profile) = parse(&std::fs::read(&path)?).map_err(|e| log::warn!("{name}: {e:#}")) else { continue };
        profile.hide_helpers();
        let kind = if name.starts_with("mem") { "Memory" } else if name.starts_with("cpu") || name.ends_with(".cpuprofile") || name.ends_with(".folded") { "Time" } else { "Profile" };
        match out.iter_mut().find(|(k, p)| k == kind && p.measures == profile.measures) {
            Some((_, whole)) => whole.add(profile),
            None => out.push((kind.into(), profile)),
        }
    }
    out.retain(|p| !p.1.samples.is_empty());
    ensure!(!out.is_empty(), "the program finished before anything could be measured");
    out.sort_by_key(|p| p.0 != "Time");
    Ok(out)
}

impl Profile {
    /// Takes out the calls that Phoenix's own Go helper adds around a program.
    fn hide_helpers(&mut self) {
        let helper: Vec<bool> = self.functions.iter().map(|f| f.file.ends_with("phoenix_profile_main.go")).collect();
        if !helper.contains(&true) {
            return;
        }
        for sample in &mut self.samples {
            sample.stack.retain(|(f, _)| !helper[*f as usize]);
        }
        self.samples.retain(|s| !s.stack.is_empty());
        for f in self.functions.iter_mut().filter(|f| f.name == "main.phoenixmain") {
            f.name = "main.main".into();
        }
    }

    fn add(&mut self, other: Profile) {
        let mut build = Builder { known: self.functions.iter().cloned().zip(0..).collect(), profile: std::mem::take(self) };
        let map: Vec<u32> = other.functions.into_iter().map(|f| build.function(f.name, f.file, f.line)).collect();
        build.profile.samples.extend(other.samples.into_iter().map(|s| Sample { stack: s.stack.into_iter().map(|(f, l)| (map[f as usize], l)).collect(), values: s.values }));
        *self = build.profile;
    }

    /// The measure people usually want: time rather than counts, live memory rather than all of it.
    pub fn best(&self) -> usize {
        let find = |name: &str| self.measures.iter().position(|m| m.name == name);
        find("cpu").or_else(|| find("alloc_space")).or_else(|| find("inuse_space")).unwrap_or(self.measures.len().saturating_sub(1))
    }

    pub fn total(&self, measure: usize) -> i64 {
        self.samples.iter().filter_map(|s| s.values.get(measure)).sum()
    }

    /// The flame graph: equal calls joined, the larger ones first.
    pub fn blocks(&self, measure: usize) -> Vec<Block> {
        #[derive(Default)]
        struct Tree {
            total: i64,
            own: i64,
            inner: HashMap<u32, Tree>,
        }
        let mut root = Tree::default();
        for sample in &self.samples {
            let value = sample.values.get(measure).copied().unwrap_or(0);
            if value <= 0 {
                continue;
            }
            root.total += value;
            let mut at = &mut root;
            for (function, _) in &sample.stack {
                at = at.inner.entry(*function).or_default();
                at.total += value;
            }
            at.own += value;
        }
        let mut out = Vec::new();
        // Without recursion: stacks can be thousands of calls deep.
        let mut work: Vec<(Tree, usize, i64, Option<usize>)> = vec![(root, 0, 0, None)];
        while let Some((tree, depth, start, parent)) = work.pop() {
            let mut inner: Vec<(u32, Tree)> = tree.inner.into_iter().collect();
            inner.sort_by_key(|(f, t)| (std::cmp::Reverse(t.total), *f));
            let mut x = start;
            for (function, tree) in inner {
                out.push(Block { function, depth, start: x, total: tree.total, own: tree.own, parent });
                x += tree.total;
                work.push((tree, depth + 1, x - out.last().unwrap().total, Some(out.len() - 1)));
            }
        }
        out
    }

    /// Functions by what they cost themselves. Recursion counts once in the total.
    pub fn rows(&self, measure: usize) -> Vec<Row> {
        let mut rows: Vec<Row> = (0..self.functions.len() as u32).map(|function| Row { function, own: 0, total: 0 }).collect();
        let mut seen: Vec<u32> = Vec::new();
        for sample in &self.samples {
            let value = sample.values.get(measure).copied().unwrap_or(0);
            seen.clear();
            for (function, _) in &sample.stack {
                if !seen.contains(function) {
                    rows[*function as usize].total += value;
                    seen.push(*function);
                }
            }
            if let Some((function, _)) = sample.stack.last() {
                rows[*function as usize].own += value;
            }
        }
        rows.retain(|r| r.total > 0);
        rows.sort_by_key(|r| (std::cmp::Reverse(r.own), std::cmp::Reverse(r.total)));
        rows
    }

    /// What each line of a file cost, calls it made included.
    pub fn lines(&self, measure: usize, is_file: impl Fn(&str) -> bool) -> BTreeMap<u32, i64> {
        let wanted: Vec<bool> = self.functions.iter().map(|f| is_file(&f.file)).collect();
        let mut out = BTreeMap::new();
        for sample in &self.samples {
            let value = sample.values.get(measure).copied().unwrap_or(0);
            let mut seen: Vec<u32> = Vec::new();
            for (function, line) in &sample.stack {
                if *line > 0 && wanted[*function as usize] && !seen.contains(line) {
                    *out.entry(*line).or_default() += value;
                    seen.push(*line);
                }
            }
        }
        out.retain(|_, v| *v > 0);
        out
    }
}

/// A value in words: `1.24 s`, `38 MB`, `1,204`.
pub fn show(value: i64, unit: &str) -> String {
    let v = value as f64;
    let time = |ns: f64| match ns {
        n if n >= 1e9 => format!("{:.2} s", n / 1e9),
        n if n >= 1e6 => format!("{:.0} ms", n / 1e6),
        n if n >= 1e3 => format!("{:.0} µs", n / 1e3),
        n => format!("{n:.0} ns"),
    };
    match unit {
        "nanoseconds" => time(v),
        "microseconds" => time(v * 1e3),
        "milliseconds" => time(v * 1e6),
        "bytes" => match v {
            b if b >= 1e9 => format!("{:.2} GB", b / 1e9),
            b if b >= 1e6 => format!("{:.1} MB", b / 1e6),
            b if b >= 1e3 => format!("{:.0} kB", b / 1e3),
            b => format!("{b:.0} B"),
        },
        _ => {
            let digits = value.to_string();
            digits.as_bytes().rchunks(3).rev().map(|c| std::str::from_utf8(c).unwrap()).collect::<Vec<_>>().join(",")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folded_stacks_become_a_graph() {
        let p = parse(b"# cpu milliseconds\nmain (a.py:9);work (a.py:3);sleep 30\nmain (a.py:9);work (a.py:4) 20\nmain (a.py:10) 10\nmain (a.py:9);work (a.py:3);work (a.py:3) 5\n").unwrap();
        assert_eq!((p.total(0), p.measures[0].unit.as_str()), (65, "milliseconds"));
        let blocks = p.blocks(0);
        assert_eq!((blocks[0].total, blocks[0].own, blocks[0].depth), (65, 10, 0));
        assert_eq!((blocks[1].start, blocks[1].total, blocks[1].parent), (0, 55, Some(0)));
        assert_eq!(blocks.iter().map(|b| b.own).sum::<i64>(), 65);
        for b in &blocks {
            let inner: i64 = blocks.iter().filter(|c| c.parent.is_some_and(|p| std::ptr::eq(&blocks[p], b))).map(|c| c.total).sum();
            assert_eq!(b.total, b.own + inner);
        }
        let rows = p.rows(0);
        let name = |r: &Row| p.functions[r.function as usize].name.clone();
        assert_eq!((name(&rows[0]).as_str(), rows[0].own), ("sleep", 30));
        assert_eq!(rows.iter().find(|r| name(r) == "work").unwrap().total, 55, "recursion counts once");
        assert_eq!(p.lines(0, |f| f == "a.py"), BTreeMap::from([(3, 35), (4, 20), (9, 55), (10, 10)]));
    }

    #[test]
    fn the_go_helper_stays_out_of_sight() {
        let f = |name: &str, file: &str| Function { name: name.into(), file: file.into(), line: 1 };
        let mut p = Profile {
            measures: Vec::new(),
            functions: vec![f("main.main", "/x/phoenix_profile_main.go"), f("main.phoenixmain", "/x/main.go"), f("main.work", "/x/main.go")],
            samples: vec![Sample { stack: vec![(0, 1), (1, 2), (2, 3)], values: vec![5] }, Sample { stack: vec![(0, 1)], values: vec![1] }],
        };
        p.hide_helpers();
        assert_eq!(p.samples.len(), 1);
        assert_eq!(p.samples[0].stack, [(1, 2), (2, 3)]);
        assert_eq!(p.functions[1].name, "main.main");
    }

    #[test]
    fn reads_node_and_macos() {
        let v8 = r#"{"nodes":[{"id":1,"callFrame":{"functionName":"(root)","url":"","lineNumber":-1},"children":[2,4]},{"id":2,"callFrame":{"functionName":"run","url":"file:///a.js","lineNumber":4},"children":[3]},{"id":3,"callFrame":{"functionName":"","url":"file:///a.js","lineNumber":9}},{"id":4,"callFrame":{"functionName":"(idle)","url":"","lineNumber":-1}}],"samples":[3,3,2,4],"timeDeltas":[0,100,200,300]}"#;
        let p = parse(v8.as_bytes()).unwrap();
        assert_eq!(p.total(0), 600);
        assert_eq!((p.blocks(0)[0].total, p.functions[p.blocks(0)[0].function as usize].line), (600, 5));
        let report = "Analysis of sampling app\nCall graph:\n    100 Thread_1   DispatchQueue_1: main\n    + 100 start  (in dyld) + 2236  [0x1]\n    +   90 main  (in app) + 40  [0x2]\n    +   ! 60 work(int)  (in app) + 12  [0x3]\n    +   10 other  (in app) + 1  [0x4]\n\nTotal number in stack\n";
        let p = parse(report.as_bytes()).unwrap();
        assert_eq!(p.total(0), 100);
        let own: BTreeMap<String, i64> = p.rows(0).into_iter().map(|r| (p.functions[r.function as usize].name.clone(), r.own)).collect();
        assert_eq!((own["work(int)"], own["main"]), (60, 30));
    }

    #[test]
    fn values_read_well() {
        assert_eq!([show(1_240_000_000, "nanoseconds"), show(38_100_000, "bytes"), show(1204, "count"), show(7, "count")], ["1.24 s", "38.1 MB", "1,204", "7"]);
    }
}
