//! Answers for conflicts that do not need a person: where both changes can stand, and why.
//!
//! Lines collide in git whenever two people touch the same place, also when what they wrote has nothing to do with
//! each other: two imports, two functions at the end of a file, two versions of a dependency. Each rule here
//! recognises one such case and can say in a sentence why its answer is right. What no rule is sure of stays a
//! conflict. Before an answer is offered the whole file is parsed with it: an answer that breaks the file, or
//! declares something twice, is thrown away.
use crate::git::Repo;
use crate::merge::{self, Chunk, Side, lines};
use crate::pack::{Loaded, Registry};
use crate::syntax::{self, Symbol, SymbolKind};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use tree_sitter::{Node, Tree};

/// Files past this are merged line by line only.
const LARGEST: usize = 2 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub text: String,
    pub why: String,
    /// Nothing about the order or the choice is a guess, so it may be used without being looked at first.
    pub sure: bool,
}

fn answer(text: impl Into<String>, why: impl Into<String>, sure: bool) -> Option<Answer> {
    Some(Answer { text: text.into(), why: why.into(), sure })
}

/// One of the three texts, with its lines and what the grammar says about it.
struct Version<'a> {
    lines: Vec<&'a str>,
    starts: Vec<usize>,
    tree: Option<Tree>,
    symbols: Vec<Symbol>,
}

impl<'a> Version<'a> {
    fn new(text: &'a str, pack: Option<&Loaded>) -> Self {
        let lines = lines(text);
        let mut starts = vec![0];
        lines.iter().for_each(|l| starts.push(starts.last().unwrap() + l.len()));
        let tree = pack.and_then(|p| syntax::parse(p, text, None));
        let symbols = pack.zip(tree.as_ref()).map(|(p, t)| syntax::symbols(p, t, text)).unwrap_or_default();
        Self { lines, starts, tree, symbols }
    }
    fn part(&self, range: &Range<u32>) -> &[&'a str] {
        &self.lines[range.start as usize..range.end as usize]
    }
    /// The part of these lines between the first and the last character that is not space.
    fn inner(&self, range: &Range<u32>) -> Option<Range<usize>> {
        let filled = |l: &&str| !l.trim().is_empty();
        let part = self.part(range);
        let first = part.iter().position(filled)?;
        let last = part.iter().rposition(filled)?;
        let (a, b) = (range.start as usize + first, range.start as usize + last);
        let lead = self.lines[a].len() - self.lines[a].trim_start().len();
        Some(self.starts[a] + lead..self.starts[b] + self.lines[b].trim_end().len())
    }
    /// The smallest piece of syntax around a range, and its direct children inside. None when a child sticks out.
    fn siblings(&self, range: &Range<u32>) -> Option<(Node<'_>, Vec<Node<'_>>)> {
        let inner = self.inner(range)?;
        let mut parent = self.tree.as_ref()?.root_node().descendant_for_byte_range(inner.start, inner.end)?;
        // One child that fills the range exactly is itself the thing that was added.
        while parent.byte_range() == inner || parent.byte_range().start == inner.start && parent.end_byte() <= inner.end {
            parent = parent.parent()?;
        }
        let mut cursor = parent.walk();
        let children: Vec<Node> = parent.children(&mut cursor).filter(|c| c.start_byte() < inner.end && c.end_byte() > inner.start).collect();
        // Some grammars count the line break into the node.
        let whole = |c: &Node| c.start_byte() >= inner.start && c.end_byte() <= self.starts[range.end as usize].max(inner.end);
        (!children.is_empty() && children.iter().all(whole)).then_some((parent, children))
    }
}

struct Case<'a> {
    name: String,
    language: &'a str,
    sides: &'a [Version<'a>; 3],
}

/// An answer for every conflict among `merge::chunks`, in their order.
pub fn answers(packs: Option<&Registry>, path: &Path, base: &str, ours: &str, theirs: &str) -> Vec<Option<Answer>> {
    let chunks = merge::chunks(base, ours, theirs);
    let conflicts: Vec<&Chunk> = chunks.iter().filter(|c| c.side == Side::Conflict).collect();
    if conflicts.is_empty() {
        return Vec::new();
    }
    let small = [base, ours, theirs].iter().all(|t| t.len() <= LARGEST);
    let pack: Option<Arc<Loaded>> = packs.filter(|_| small).and_then(|p| p.load_for_path(path));
    let sides = [base, ours, theirs].map(|t| Version::new(t, pack.as_deref()));
    let case = Case { name: path.file_name().unwrap_or_default().to_string_lossy().to_lowercase(), language: pack.as_ref().map_or("", |p| p.manifest.id.as_str()), sides: &sides };
    let mut found: Vec<Option<Answer>> = conflicts.iter().map(|c| case.answer(c)).collect();
    if let Some(packs) = packs.filter(|_| small) {
        let clean = |text: &str| sound(packs, path, text);
        // When a side is broken already, a broken result proves nothing.
        if clean(ours) && clean(theirs) {
            let good = |found: &[Option<Answer>]| {
                let text = assemble(base, ours, theirs, |i| found[i].as_ref().map(|a| a.text.clone()));
                clean(&text) && twice(packs, path, ours, theirs, &text).is_empty()
            };
            if !good(&found) {
                let alone: Vec<bool> = (0..found.len()).map(|i| found[i].is_none() || good(&(0..found.len()).map(|n| found[n].clone().filter(|_| n == i)).collect::<Vec<_>>())).collect();
                found.iter_mut().zip(&alone).for_each(|(a, ok)| if !ok { *a = None });
                if !good(&found) {
                    // Each is fine alone and they do not fit together, so none is certain.
                    found.iter_mut().flatten().for_each(|a| a.sure = false);
                }
            }
        }
    }
    found
}

/// The merged file: changes of one side as they are, and for each conflict what `pick` gives, or our side.
pub fn assemble(base: &str, ours: &str, theirs: &str, mut pick: impl FnMut(usize) -> Option<String>) -> String {
    let (b, o, t) = (lines(base), lines(ours), lines(theirs));
    let (mut out, mut at, mut n) = (String::new(), 0usize, 0usize);
    for c in merge::chunks(base, ours, theirs) {
        out.extend(b[at..c.base.start as usize].iter().copied());
        at = c.base.end as usize;
        let mine = || o[c.ours.start as usize..c.ours.end as usize].concat();
        match c.side {
            Side::Conflict => {
                out.push_str(&pick(n).unwrap_or_else(mine));
                n += 1;
            }
            Side::Theirs => out.extend(t[c.theirs.start as usize..c.theirs.end as usize].iter().copied()),
            _ => out.push_str(&mine()),
        }
    }
    out.extend(b[at..].iter().copied());
    out
}

/// Whether a text parses. True as well when there is no telling.
pub fn sound(packs: &Registry, path: &Path, text: &str) -> bool {
    let Some(pack) = packs.load_for_path(path) else { return true };
    let Some(tree) = syntax::parse(&pack, text, None) else { return true };
    // Of the exact parsers only those that need no other program: this runs for every answer.
    let exact = matches!(pack.manifest.id.as_str(), "json" | "yaml" | "toml" | "xml" | "gomod");
    if exact { crate::check::check(&pack, &tree, text, Some(path)).is_empty() } else { !tree.root_node().has_error() }
}

/// Names a merge declares more often than either side did. Git sees no conflict when both sides add the same
/// function in different places, and the result does not build.
pub fn twice(packs: &Registry, path: &Path, ours: &str, theirs: &str, merged: &str) -> Vec<String> {
    let Some(pack) = packs.load_for_path(path).filter(|_| merged.len() <= LARGEST) else { return Vec::new() };
    let count = |text: &str| {
        let mut counts: BTreeMap<(String, String, &'static str), usize> = BTreeMap::new();
        if let Some(tree) = syntax::parse(&pack, text, None) {
            for s in syntax::symbols(&pack, &tree, text).into_iter().filter(|s| s.kind != SymbolKind::Heading) {
                *counts.entry((s.container, s.name, s.kind.label())).or_default() += 1;
            }
        }
        counts
    };
    let (o, t) = (count(ours), count(theirs));
    let more = |key: &(String, String, &'static str), n: usize| n > 1 && n > o.get(key).copied().unwrap_or(0).max(t.get(key).copied().unwrap_or(0));
    count(merged).into_iter().filter(|(key, n)| more(key, *n)).map(|((_, name, _), _)| name).collect()
}

fn squeeze(lines: &[&str]) -> String {
    lines.iter().flat_map(|l| l.split_whitespace()).collect::<Vec<_>>().join(" ")
}

/// When every line of `from` became the same line further in or out, does the same to `other`.
fn indented(from: &[&str], to: &[&str], other: &[&str]) -> Option<String> {
    let lead = |l: &str| l[..l.len() - l.trim_start().len()].to_string();
    let mut change: Option<(String, String)> = None;
    if from.len() != to.len() {
        return None;
    }
    for (a, b) in from.iter().zip(to).filter(|(a, _)| !a.trim().is_empty()) {
        let (x, y) = (lead(a), lead(b));
        if a.trim() != b.trim() {
            return None;
        }
        let step = if let Some(more) = y.strip_suffix(x.as_str()) { (String::new(), more.to_string()) } else { (x.strip_suffix(y.as_str())?.to_string(), String::new()) };
        if *change.get_or_insert_with(|| step.clone()) != step {
            return None;
        }
    }
    let (less, more) = change.filter(|c| c.0 != c.1)?;
    other.iter().map(|l| if l.trim().is_empty() { Some(l.to_string()) } else { l.strip_prefix(less.as_str()).map(|l| format!("{more}{l}")) }).collect()
}

fn blank(lines: &[&str]) -> bool {
    lines.iter().all(|l| l.trim().is_empty())
}

impl Case<'_> {
    fn answer(&self, chunk: &Chunk) -> Option<Answer> {
        let [base, ours, theirs] = self.sides;
        let (b, o, t) = (base.part(&chunk.base), ours.part(&chunk.ours), theirs.part(&chunk.theirs));
        // Where the depth of a line is part of what it says.
        let strict = matches!(self.language, "python" | "yaml" | "make" | "markdown") || self.language.is_empty();
        for (one, other, whose) in [(o, t, "Yours"), (t, o, "Theirs")] {
            if !blank(b) && squeeze(one) == squeeze(b) {
                return match indented(b, one, other) {
                    Some(text) => answer(text, format!("{whose} only moved these lines sideways, so the other change moves with them"), true),
                    None => answer(other.concat(), format!("{whose} only changed the spacing here"), !strict),
                };
            }
        }
        if !blank(o) && squeeze(o) == squeeze(t) {
            return answer(o.concat(), "Both wrote the same with different spacing", !strict);
        }
        self.imports(chunk)
            .or_else(|| self.whole_lines(b, o, t))
            .or_else(|| self.entries(chunk, b, o, t))
            .or_else(|| self.additions(chunk, b, o, t))
            .or_else(|| self.contained(b, o, t))
            .or_else(|| self.neighbours(b, o, t))
            // Two changes in one line may well be about each other, so somebody should look.
            .or_else(|| merge::simple(&b.concat(), &o.concat(), &t.concat()).and_then(|text| answer(text, "The two sides changed different words of these lines", false)))
    }

    // ---------------------------------------------------------------- imports

    /// Import statements of these lines, each whole and with nothing else between them. Blank lines are empty.
    fn statements(&self, version: &Version, range: &Range<u32>) -> Option<Vec<String>> {
        const KINDS: [&str; 16] = [
            "import_spec", "import_statement", "import_from_statement", "future_import_statement", "use_declaration", "import_declaration", "import_header", "import", "using_directive",
            "preproc_include", "namespace_use_declaration", "import_or_export", "library_import", "import_list_item", "extern_crate_declaration", "package_import",
        ];
        let root = version.tree.as_ref()?.root_node();
        let (mut out, mut line) = (Vec::new(), range.start as usize);
        while line < range.end as usize {
            let text = version.lines[line];
            if text.trim().is_empty() {
                out.push(String::new());
                line += 1;
                continue;
            }
            let at = version.starts[line] + text.len() - text.trim_start().len();
            let mut node = root.descendant_for_byte_range(at, at + 1)?;
            // The outermost import that begins here: `import_spec` in Go's list, the statement elsewhere.
            let mut found = None;
            while node.start_byte() == at || node.start_position().row == line {
                if node.is_named() && KINDS.contains(&node.kind()) {
                    found = Some(node);
                }
                match node.parent() { Some(parent) => node = parent, None => break }
            }
            let end = found?.end_byte();
            let last = version.starts.partition_point(|s| *s < end) - 1;
            if last >= range.end as usize {
                return None;
            }
            out.push(version.lines[line..=last].concat());
            line = last + 1;
        }
        Some(out)
    }

    fn imports(&self, chunk: &Chunk) -> Option<Answer> {
        let [base, ours, theirs] = self.sides;
        let b = if blank(base.part(&chunk.base)) { Vec::new() } else { self.statements(base, &chunk.base)? };
        let (o, t) = (self.statements(ours, &chunk.ours)?, self.statements(theirs, &chunk.theirs)?);
        let text = merge_statements(&b, &o, &t, self.language == "go")?;
        answer(text, "Both changed the imports, and their order does not matter", true)
    }

    // ---------------------------------------------------------------- files that are lists of lines

    fn whole_lines(&self, b: &[&str], o: &[&str], t: &[&str]) -> Option<Answer> {
        let checksums = self.name == "go.sum" || self.name == "go.work.sum";
        let patterns = self.name.ends_with("ignore") && self.name.starts_with('.') && ![b, o, t].iter().any(|part| part.iter().any(|l| l.starts_with('!')));
        if !checksums && !patterns {
            return None;
        }
        let gone = |l: &str| b.contains(&l) && (!o.contains(&l) || !t.contains(&l));
        let mut out: Vec<&str> = o.iter().copied().filter(|l| !gone(l)).collect();
        out.extend(t.iter().copied().filter(|l| !gone(l) && (!o.contains(l) || l.trim().is_empty())).collect::<Vec<_>>());
        if checksums {
            out.sort_unstable();
            out.dedup();
            return answer(out.concat(), "Checksums of both sides are needed", true);
        }
        ends_lines(&out).then(|| answer(out.concat(), "Patterns of both sides are kept", true))?
    }

    // ---------------------------------------------------------------- one entry to a line

    /// The name of the entry a line holds, when the line holds exactly one.
    fn key(&self, version: &Version, line: usize) -> Option<String> {
        let text = version.lines[line].trim();
        let body = text.trim_end_matches(',').trim_end();
        let balanced = || {
            let mut depth = 0i32;
            let mut quote = None;
            for c in body.chars() {
                match (quote, c) {
                    (Some(q), c) if q == c => quote = None,
                    (Some(_), _) => {}
                    (None, '"' | '\'' | '`') => quote = Some(c),
                    (None, '(' | '[' | '{') => depth += 1,
                    (None, ')' | ']' | '}') => depth -= 1,
                    _ => {}
                }
                if depth < 0 {
                    return false;
                }
            }
            depth == 0 && quote.is_none()
        };
        let name = |s: &str| (!s.trim().is_empty()).then(|| s.trim().trim_matches(['"', '\'']).to_string());
        match self.language {
            _ if text.starts_with('#') || text.starts_with("//") => None,
            "json" => { let rest = body.strip_prefix('"')?; let (key, value) = rest.split_once('"')?; (value.trim_start().starts_with(':') && balanced()).then(|| key.to_string()) }
            "toml" => { let (key, _) = body.split_once('=')?; (balanced() && !text.starts_with('[')).then(|| name(key))? }
            "yaml" => {
                let (key, value) = body.split_once(':')?;
                let (value, indent) = (value.trim(), version.lines[line].len() - version.lines[line].trim_start().len());
                let plain = !value.is_empty() && !value.starts_with(['|', '>', '&']) && !key.starts_with('-') && balanced();
                plain.then(|| format!("{indent} {}", key.trim()))
            }
            "gomod" => {
                let words: Vec<&str> = text.split("//").next()?.split_whitespace().collect();
                match words[..] { [module, version] if version.starts_with('v') => name(module), ["require", module, version] if version.starts_with('v') => name(module), _ => None }
            }
            _ if self.name.starts_with(".env") => { let (key, _) = text.split_once('=')?; name(key.trim_start_matches("export ")) }
            _ if self.name.starts_with("requirements") && self.name.ends_with(".txt") => name(text.split(['=', '<', '>', '~', '!', '[', ';', ' ']).next()?).filter(|_| !text.starts_with('-')),
            _ => {
                // Fields of a type, members of an enum, and `name: value` in a literal.
                const KINDS: [&str; 14] = [
                    "field_declaration", "property_signature", "public_field_definition", "enum_variant", "enum_assignment", "enum_constant", "enumerator", "enum_entry", "pair", "keyed_element", "field_initializer",
                    "shorthand_property_identifier", "property_identifier", "enum_member_declaration",
                ];
                let at = version.starts[line] + version.lines[line].len() - version.lines[line].trim_start().len();
                let mut node = version.tree.as_ref()?.root_node().descendant_for_byte_range(at, at + 1)?;
                let mut found = None;
                while node.start_byte() == at {
                    if KINDS.contains(&node.kind()) {
                        found = Some(node);
                    }
                    match node.parent() { Some(parent) => node = parent, None => break }
                }
                let node = found?;
                if node.end_position().row != line || node.parent()?.kind().contains("statement_block") {
                    return None;
                }
                let end = body.find(|c: char| !(c.is_alphanumeric() || "_$'\"".contains(c))).unwrap_or(body.len());
                name(&body[..end])
            }
        }
    }

    fn entries(&self, chunk: &Chunk, b: &[&str], o: &[&str], t: &[&str]) -> Option<Answer> {
        let keyed = |version: &Version, range: &Range<u32>| -> Option<Vec<(String, String)>> {
            let list: Vec<(String, String)> = (range.start as usize..range.end as usize).map(|i| Some((self.key(version, i)?, version.lines[i].to_string()))).collect::<Option<_>>()?;
            let names: HashSet<&String> = list.iter().map(|e| &e.0).collect();
            (names.len() == list.len()).then_some(list)
        };
        let [base, ours, theirs] = self.sides;
        let (b_list, o_list, t_list) = (keyed(base, &chunk.base)?, keyed(ours, &chunk.ours)?, keyed(theirs, &chunk.theirs)?);
        // Whether the last entry ends in a comma is about its place, not about the entry.
        let comma = |line: &str| line.trim_end().ends_with(',');
        let commas = [b, o, t].iter().any(|p| p.iter().any(|l| comma(l)));
        let last = match (o.last(), t.last()) {
            (Some(a), Some(c)) if comma(a) == comma(c) => comma(a),
            (Some(a), None) | (None, Some(a)) => comma(a),
            (None, None) => return None,
            _ => return None,
        };
        let strip = |line: &str| if commas { line.trim_end().trim_end_matches(',').trim_end().to_string() } else { line.trim_end().to_string() };
        let map = |list: &[(String, String)]| list.iter().map(|(k, l)| (k.clone(), strip(l))).collect::<HashMap<_, _>>();
        let (bm, om, tm) = (map(&b_list), map(&o_list), map(&t_list));
        let mut raised = Vec::new();
        let mut pick = |key: &String| -> Option<Option<String>> {
            let (was, mine, other) = (bm.get(key), om.get(key), tm.get(key));
            let same = |a: Option<&String>, c: Option<&String>| a.map(|l| squeeze(&[l])) == c.map(|l| squeeze(&[l]));
            if same(mine, other) || same(other, was) {
                return Some(mine.cloned());
            }
            if same(mine, was) {
                return Some(other.cloned());
            }
            let higher = newer(mine?, other?)?;
            raised.push(key.clone());
            Some(Some(higher.to_string()))
        };
        // Ours in our order, and what only they have after the entry it follows there.
        let mut order: Vec<String> = o_list.iter().map(|e| e.0.clone()).collect();
        let sorted = |list: &[(String, String)]| list.windows(2).all(|w| w[0].0 <= w[1].0);
        for (i, (key, _)) in t_list.iter().enumerate() {
            if !order.contains(key) {
                let after = t_list[..i].iter().rev().find_map(|(k, _)| order.iter().position(|x| x == k)).map_or(0, |p| p + 1);
                // Things both added at one spot: ours first.
                let after = if after == 0 && b_list.is_empty() { order.len() } else { order[after..].iter().take_while(|k| !bm.contains_key(*k) && !tm.contains_key(*k)).count() + after };
                order.insert(after, key.clone());
            }
        }
        if sorted(&o_list) && sorted(&t_list) && o_list.len() > 1 && t_list.len() > 1 {
            order.sort();
        }
        let kept: Vec<String> = order.iter().map(&mut pick).collect::<Option<Vec<_>>>()?.into_iter().flatten().collect();
        let count = kept.len();
        let text: String = kept.into_iter().enumerate().map(|(i, line)| format!("{line}{}\n", if commas && (i + 1 < count || last) { "," } else { "" })).collect();
        if !raised.is_empty() {
            return answer(text, format!("Both raised {}; this takes the higher version", raised.join(", ")), false);
        }
        let data = matches!(self.language, "json" | "toml" | "yaml" | "gomod") || self.name.starts_with(".env") || self.name.starts_with("requirements");
        answer(text, "The two sides changed different entries", data)
    }

    // ---------------------------------------------------------------- both added something

    fn additions(&self, chunk: &Chunk, b: &[&str], o: &[&str], t: &[&str]) -> Option<Answer> {
        if !blank(b) || blank(o) || blank(t) {
            return None;
        }
        // The end of a function looks like the end of any other, so a diff may cut one line off. Try the places the
        // same addition could also be said to be.
        let [_, ours, theirs] = self.sides;
        let (mut oc, mut tc) = (chunk.ours.clone(), chunk.theirs.clone());
        for moved in 0..40u32 {
            if let Some((text, why, sure)) = self.beside(ours, &oc, theirs, &tc) {
                let tail: String = ours.lines[(chunk.ours.start - moved) as usize..chunk.ours.start as usize].concat();
                let whole = format!("{text}{tail}");
                return answer(whole.strip_prefix(tail.as_str())?, why, sure);
            }
            if oc.start == 0 || tc.start == 0 || !b.is_empty() || ours.lines[oc.start as usize - 1] != ours.lines[oc.end as usize - 1] || theirs.lines[tc.start as usize - 1] != theirs.lines[tc.end as usize - 1] {
                break;
            }
            (oc, tc) = (oc.start - 1..oc.end - 1, tc.start - 1..tc.end - 1);
        }
        let item = |l: &&str| { let l = l.trim_start(); l.is_empty() || l.starts_with("- ") || l.starts_with("* ") || l.starts_with("  ") };
        let prose = self.language == "markdown" || self.name.ends_with(".txt") || self.name.ends_with(".md");
        if prose && o.iter().all(|l| item(&l)) && t.iter().all(|l| item(&l)) && ends_lines(o) {
            let extra: String = t.iter().filter(|l| !o.contains(l)).copied().collect();
            return answer(format!("{}{extra}", o.concat()), "Both added to the same list", false);
        }
        None
    }

    fn beside(&self, ours: &Version, oc: &Range<u32>, theirs: &Version, tc: &Range<u32>) -> Option<(String, String, bool)> {
        let ((parent, mine), (other, added)) = (ours.siblings(oc)?, theirs.siblings(tc)?);
        if parent.kind() != other.kind() {
            return None;
        }
        let (a, c) = (ours.part(oc).concat(), theirs.part(tc).concat());
        if !a.ends_with('\n') {
            return None;
        }
        const LISTS: [&str; 6] = ["literal_value", "array", "list", "array_expression", "initializer_list", "set"];
        if LISTS.contains(&parent.kind()) {
            let closed = |t: &str| t.trim_end().ends_with(',');
            return (closed(&a) && closed(&c)).then(|| (format!("{a}{c}"), "Both added entries to the same list".into(), false));
        }
        let (mine, added) = (declared(ours, &mine)?, declared(theirs, &added)?);
        if mine.iter().any(|m| added.iter().any(|x| x.0 == m.0)) {
            return None;
        }
        // `Lexer.isName` and `isName` may well be two takes on one thing.
        let parts = |d: &(String, SymbolKind)| d.0.split_once('.').map(|(c, n)| (c.is_empty(), n.to_string())).unwrap_or_default();
        let related = mine.iter().any(|m| added.iter().any(|x| { let ((a, m), (b, x)) = (parts(m), parts(x)); m == x && (a || b) }));
        let sure = !related && mine.iter().chain(&added).all(|d| !matches!(d.1, SymbolKind::Field | SymbolKind::Heading | SymbolKind::Constant));
        let spaced = a.ends_with("\n\n") || c.starts_with('\n') || oc.len() == 1 && tc.len() == 1;
        let names = |list: &[(String, SymbolKind)]| list.iter().map(|d| d.0.rsplit('.').next().unwrap_or_default()).take(3).collect::<Vec<_>>().join(", ");
        Some((format!("{a}{}{c}", if spaced { "" } else { "\n" }), format!("You added {} and they added {}, which have nothing to do with each other", names(&mine), names(&added)), sure))
    }

    /// One side has everything the other has, and more.
    fn contained(&self, b: &[&str], o: &[&str], t: &[&str]) -> Option<Answer> {
        if !blank(b) || blank(o) || blank(t) {
            return None;
        }
        let within = |small: &[&str], large: &[&str]| small.len() < large.len() && large.windows(small.len()).any(|w| w == small);
        if within(o, t) {
            return answer(t.concat(), "Theirs has all that yours adds here, and more", false);
        }
        within(t, o).then(|| answer(o.concat(), "Yours has all that theirs adds here, and more", false))?
    }

    fn neighbours(&self, b: &[&str], o: &[&str], t: &[&str]) -> Option<Answer> {
        let text = merge::apart(b, o, t)?;
        answer(text, "The two sides changed different lines that are next to each other", false)
    }
}

fn ends_lines(lines: &[&str]) -> bool {
    lines.iter().all(|l| l.ends_with('\n'))
}

/// What a run of siblings declares, when every one of them is a declaration or belongs to one.
fn declared(version: &Version, nodes: &[Node]) -> Option<Vec<(String, SymbolKind)>> {
    let mut out = Vec::new();
    for node in nodes {
        let kind = node.kind();
        if !node.is_named() || kind.contains("comment") || kind.contains("attribute") || kind.contains("decorator") || kind.contains("annotation") {
            // Separators belong to what they separate; any other word would be half of something.
            if node.is_named() || matches!(kind, "," | ";" | "\n") { continue } else { return None }
        }
        if kind == "expression_statement" || kind.ends_with("_expression") {
            return None;
        }
        let (from, to) = (node.start_position().row as u32, node.end_position().row as u32);
        let top = version.symbols.iter().filter(|s| s.line >= from && s.end_line <= to).min_by_key(|s| (s.depth, s.line))?;
        if matches!(top.kind, SymbolKind::Variable | SymbolKind::Key) {
            return None;
        }
        out.push((format!("{}.{}", top.container, top.name), top.kind));
    }
    (!out.is_empty()).then_some(out)
}

/// The line with the higher version, when the two differ in nothing else.
fn newer<'a>(a: &'a str, b: &'a str) -> Option<&'a str> {
    let version = regex::Regex::new(r"\d+(?:\.\d+)+(?:[-+][0-9A-Za-z.\-]+)?").ok()?;
    let (x, y) = (version.find(a)?, version.find(b)?);
    if a[..x.start()] != b[..y.start()] || a[x.end()..] != b[y.end()..] {
        return None;
    }
    let parts = |v: &str| {
        let (numbers, rest) = v.split_once(['-', '+']).map_or((v, None), |(n, r)| (n, Some(r.to_string())));
        (numbers.split('.').map(|n| n.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>(), rest)
    };
    let ((p, pre_a), (q, pre_b)) = (parts(x.as_str()), parts(y.as_str()));
    let order = p.cmp(&q).then_with(|| match (&pre_a, &pre_b) {
        // 2.0.0 comes after 2.0.0-beta.
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (a, b) => a.cmp(b),
    });
    Some(if order.is_ge() { a } else { b })
}

// ---------------------------------------------------------------- import statements

/// `import { a, b } from "x"` as what is around the list, and the list.
fn listed(statement: &str) -> (String, Option<Vec<String>>) {
    let split = |list: &str| {
        let (mut out, mut depth, mut now) = (Vec::new(), 0, String::new());
        for c in list.chars() {
            match c { '{' | '(' => depth += 1, '}' | ')' => depth -= 1, _ => {} }
            if c == ',' && depth == 0 { out.push(std::mem::take(&mut now)) } else { now.push(c) }
        }
        out.push(now);
        out.into_iter().map(|s| s.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|s| !s.is_empty()).collect()
    };
    let brackets = [('{', '}'), ('(', ')')].into_iter().find_map(|(open, close)| Some((statement.find(open)?, statement.rfind(close)?)).filter(|(a, b)| a < b));
    if let Some((a, b)) = brackets {
        return (format!("{}\0{}", &statement[..=a], &statement[b..]), Some(split(&statement[a + 1..b])));
    }
    match statement.split_once(" import ") {
        Some((from, list)) if statement.trim_start().starts_with("from ") && !list.contains('#') => (format!("{from} import \0\n"), Some(split(list.trim_end()))),
        _ => (statement.trim_end().to_string(), None),
    }
}

/// The names a statement brings in, as far as it says them.
fn bound(statement: &str) -> Vec<String> {
    let last = |s: &str| s.rsplit(" as ").next().unwrap_or(s).trim().trim_start_matches("type ").trim().to_string();
    let (head, list) = listed(statement);
    let mut names: Vec<String> = list.unwrap_or_default().iter().map(|i| last(i)).filter(|n| n != "self" && n != "*").collect();
    // `import name from` and `import name, { … } from`, but not `import "x"`.
    let first = head.trim_start().strip_prefix("import ").map(|r| r.trim_start().trim_start_matches("type ").split([' ', ',', '{', ';']).next().unwrap_or_default());
    if head.contains(" from ") || head.contains("} from") {
        names.extend(first.filter(|n| !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$')).map(str::to_string));
    }
    names
}

/// `in_order` for languages whose formatter puts imports in order anyway.
fn merge_statements(b: &[String], o: &[String], t: &[String], in_order: bool) -> Option<String> {
    let parse = |list: &[String]| list.iter().filter(|s| !s.is_empty()).map(|s| listed(s)).collect::<Vec<_>>();
    let (bp, op, tp) = (parse(b), parse(o), parse(t));
    if op.is_empty() && tp.is_empty() {
        return None;
    }
    let find = |list: &[(String, Option<Vec<String>>)], key: &str| list.iter().find(|e| e.0 == key).cloned();
    // None when it is gone on purpose.
    let decide = |key: &str, statement: &str| -> Option<Option<String>> {
        let (was, mine, other) = (find(&bp, key), find(&op, key), find(&tp, key));
        match (&was, &mine, &other) {
            (Some(was), None, Some(other)) => return if was == other { Some(None) } else { None },
            (Some(was), Some(mine), None) => return if was == mine { Some(None) } else { None },
            _ => {}
        }
        let (Some((_, Some(x))), Some((_, Some(y)))) = (&mine, &other) else { return Some(Some(statement.to_string())) };
        let old = was.and_then(|w| w.1).unwrap_or_default();
        let gone = |i: &String| old.contains(i) && (!x.contains(i) || !y.contains(i));
        let mut items: Vec<String> = x.iter().filter(|i| !gone(i)).cloned().collect();
        let sorted = |l: &[String]| l.len() > 1 && l.windows(2).all(|w| w[0].to_lowercase() <= w[1].to_lowercase());
        let tidy = sorted(x) && sorted(y);
        items.extend(y.iter().filter(|i| !gone(i) && !x.contains(i)).cloned());
        if items == *x {
            return Some(Some(statement.to_string()));
        }
        if tidy {
            items.sort_by_key(|i| i.to_lowercase());
        }
        let (head, tail) = key.split_once('\0')?;
        // One name to a line stays one name to a line.
        if statement.trim_end().contains('\n') {
            let indent: String = statement.lines().nth(1)?.chars().take_while(|c| c.is_whitespace()).collect();
            let list: String = items.iter().map(|i| format!("{indent}{i},\n")).collect();
            return Some(Some(format!("{head}\n{list}{tail}")));
        }
        let pad = if head.ends_with('{') && statement.contains("{ ") { " " } else { "" };
        Some(Some(format!("{head}{pad}{}{pad}{tail}", items.join(", "))))
    };
    let mut out: Vec<String> = Vec::new();
    // Where each statement ended up, to put what only they have beside its neighbour.
    let mut keys: Vec<String> = Vec::new();
    for s in o {
        if s.is_empty() {
            out.push("\n".into());
            keys.push(String::new());
            continue;
        }
        let key = listed(s).0;
        if let Some(text) = decide(&key, s)? {
            out.push(text);
            keys.push(key);
        }
    }
    let mut previous: Option<String> = None;
    let mut fresh = HashSet::new();
    for s in t.iter().filter(|s| !s.is_empty()) {
        let key = listed(s).0;
        if find(&op, &key).is_none() && let Some(text) = decide(&key, s)? {
            let at = previous.as_ref().and_then(|p| keys.iter().position(|k| k == p)).map_or_else(|| keys.iter().rposition(|k| !k.is_empty()).map_or(0, |p| p + 1), |p| p + 1);
            out.insert(at, text);
            keys.insert(at, key.clone());
            fresh.insert(key.clone());
        }
        previous = Some(key);
    }
    // A group that was in order on both sides stays in order.
    // The module that is named in quotes, or the statement itself.
    let word = |k: &str| {
        let quote = k.rfind(['"', '\'']).and_then(|end| k[..end].rfind(['"', '\'']).map(|start| &k[start + 1..end]));
        quote.unwrap_or(k).trim().to_lowercase()
    };
    let ordered = |list: &[&String]| list.windows(2).all(|w| word(w[0]) <= word(w[1]));
    let theirs: Vec<&String> = tp.iter().map(|e| &e.0).collect();
    let mut from = 0;
    while from < keys.len() {
        let to = keys[from..].iter().position(String::is_empty).map_or(keys.len(), |n| from + n);
        let group: Vec<&String> = keys[from..to].iter().collect();
        let own: Vec<&String> = group.iter().copied().filter(|k| !fresh.contains(*k)).collect();
        let tidy = ordered(&own) && ordered(&theirs) && (in_order || own.len() > 1 || theirs.len() > 1);
        if to - from > 1 && own.len() < group.len() && tidy {
            let mut both: Vec<(String, String)> = (from..to).map(|i| (word(&keys[i]), out[i].clone())).collect();
            both.sort_by(|a, b| a.0.cmp(&b.0));
            both.into_iter().enumerate().for_each(|(i, (_, text))| out[from + i] = text);
        }
        from = to + 1;
    }
    // One name from two places is a question of which.
    let clash = |list: &[String]| {
        let mut seen = HashSet::new();
        list.iter().flat_map(|s| bound(s)).any(|n| !seen.insert(n))
    };
    if clash(&out) && !clash(o) && !clash(t) {
        return None;
    }
    Some(out.iter().map(|s| if s.ends_with('\n') { s.clone() } else { format!("{s}\n") }).collect())
}

// ---------------------------------------------------------------- a whole repository

/// What awaits in one conflicted file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outlook {
    pub total: usize,
    /// How many have an answer that needs no look, and how many have any.
    pub sure: usize,
    pub answered: usize,
    /// Git put the same conflict together the way it was resolved before.
    pub remembered: bool,
    /// Someone, perhaps an agent, already took the markers out of the file.
    pub edited: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub path: String,
    /// Why each conflict that was resolved could be.
    pub reasons: Vec<String>,
    pub left: usize,
}

fn marked(text: &str) -> bool {
    text.lines().any(|l| l.starts_with("<<<<<<< ") || l.starts_with(">>>>>>> "))
}

impl Repo {
    pub fn outlook(&self, packs: Option<&Registry>, path: &str) -> anyhow::Result<Outlook> {
        let [base, ours, theirs] = self.conflict_texts(path)?.map(|t| t.replace("\r\n", "\n"));
        let found = answers(packs, Path::new(path), &base, &ours, &theirs);
        let on_disk = std::fs::read_to_string(self.root.join(path)).unwrap_or_default();
        let whole = !marked(&on_disk);
        // Git lists the conflicts it saw for the first time, and leaves out those it could settle from memory.
        let new = std::fs::read_to_string(self.dir.join("MERGE_RR")).unwrap_or_default().split('\0').any(|e| e.split_once('\t').is_some_and(|e| e.1 == path));
        Ok(Outlook {
            total: found.len(),
            sure: found.iter().flatten().filter(|a| a.sure).count(),
            answered: found.iter().flatten().count(),
            remembered: whole && !new && self.dir.join("MERGE_RR").exists(),
            edited: whole && new,
        })
    }

    /// Resolves every file whose conflicts all have an answer, and leaves the others exactly as they are. With
    /// `likely`, answers that somebody should look at count too.
    pub fn resolve_known(&self, packs: Option<&Registry>, likely: bool, write: bool) -> anyhow::Result<Vec<Report>> {
        let mut reports = Vec::new();
        for conflict in self.status()?.conflicts.into_iter().filter(|c| !c.resolved) {
            let path = conflict.path.clone();
            let mut report = Report { path: path.clone(), reasons: Vec::new(), left: 1 };
            if let (true, Ok(texts)) = (conflict.mergeable(), self.conflict_texts(&path)) {
                if self.outlook(None, &path)?.remembered {
                    if write {
                        self.run(&["add", "--", &path])?;
                    }
                    report = Report { reasons: vec!["Resolved the way you did it last time".into()], left: 0, ..report };
                } else {
                    let [base, ours, theirs] = texts.map(|t| t.replace("\r\n", "\n"));
                    let found = answers(packs, Path::new(&path), &base, &ours, &theirs);
                    let used: Vec<&Answer> = found.iter().flatten().filter(|a| a.sure || likely).collect();
                    report.left = found.len() - used.len();
                    report.reasons = used.iter().map(|a| a.why.clone()).collect();
                    let merged = || assemble(&base, &ours, &theirs, |i| found[i].as_ref().map(|a| a.text.clone()));
                    // The same name twice can also come from changes that did not collide.
                    if report.left == 0 && packs.is_some_and(|p| !twice(p, Path::new(&path), &ours, &theirs, &merged()).is_empty()) {
                        report.left = 1;
                    }
                    if report.left == 0 && write {
                        self.resolve_with(&path, &merged())?;
                    }
                }
            }
            reports.push(report);
        }
        Ok(reports)
    }

    /// Takes a file as it is on disk for the answer.
    pub fn accept_file(&self, path: &str) -> anyhow::Result<()> {
        self.run(&["add", "-A", "--", path]).map(|_| ())
    }
}

// ---------------------------------------------------------------- generated files

/// The command that writes a file nobody writes by hand, so that merging it is a waste of time.
pub fn generated(path: &str) -> Option<&'static str> {
    Some(match path.rsplit('/').next()? {
        "package-lock.json" => "npm install --package-lock-only --ignore-scripts",
        "pnpm-lock.yaml" => "pnpm install --lockfile-only --ignore-scripts",
        "yarn.lock" => "yarn install --ignore-scripts",
        "bun.lock" => "bun install --lockfile-only --ignore-scripts",
        "Cargo.lock" => "cargo metadata --format-version 1 > /dev/null",
        "poetry.lock" => "poetry lock",
        "uv.lock" => "uv lock",
        "composer.lock" => "composer update --lock --no-scripts",
        "Gemfile.lock" => "bundle lock",
        "go.sum" => "go mod tidy",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(name: &str, base: &str, ours: &str, theirs: &str) -> Vec<Option<Answer>> {
        answers(None, Path::new(name), base, ours, theirs)
    }

    #[test]
    fn versions_compare_by_number() {
        assert_eq!(newer("\"a\": \"^1.9.0\"", "\"a\": \"^1.10.0\""), Some("\"a\": \"^1.10.0\""));
        assert_eq!(newer("a v2.0.0-beta", "a v2.0.0"), Some("a v2.0.0"));
        assert_eq!(newer("a 1.2", "b 1.3"), None);
    }

    #[test]
    fn lists_of_lines_join() {
        let got = plain("go.sum", "a h1\nd h1\n", "a h1\nb h1\nd h1\n", "a h1\nc h1\nd h1\n");
        assert_eq!(got[0].as_ref().unwrap().text, "b h1\nc h1\n");
        let got = plain(".gitignore", "a\n", "a\nb\n", "a\nc\n");
        assert_eq!((got[0].as_ref().unwrap().text.as_str(), got[0].as_ref().unwrap().sure), ("b\nc\n", true));
        // With an exception among the patterns their order means something.
        assert!(plain(".gitignore", "a\n", "a\nb\n", "a\n!c\n")[0].is_none());
        let got = plain(".env", "A=1\nB=1\n", "A=2\nB=1\n", "A=1\nB=2\n");
        assert_eq!(got[0].as_ref().unwrap().text, "A=2\nB=2\n");
        assert!(plain(".env", "A=1\n", "A=2\n", "A=3\n")[0].is_none());
    }

    #[test]
    fn statements_merge_by_what_they_import() {
        let list = |text: &str| text.split_inclusive('\n').map(str::to_string).collect::<Vec<_>>();
        let merged = |b, o, t| merge_statements(&list(b), &list(o), &list(t), false);
        assert_eq!(merged("import { a } from 'x';\n", "import { a, c } from 'x';\n", "import { a, b } from 'x';\nimport y from 'y';\n").unwrap(), "import { a, b, c } from 'x';\nimport y from 'y';\n");
        assert_eq!(merged("from m import a, b\n", "from m import a, b, d\n", "from m import b, c\n").unwrap(), "from m import b, c, d\n");
        assert_eq!(merged("import a\nimport c\n", "import a\nimport c\nimport d\n", "import a\nimport b\n").unwrap(), "import a\nimport b\nimport d\n");
        assert!(merged("", "import { a } from 'x';\n", "import { a } from 'y';\n").is_none(), "one name from two places");
        assert!(merged("", "from m import a\n", "from n import b as a\n").is_none());
        // Changed here and removed there is a question.
        assert!(merged("import { a } from 'x';\n", "import { a, b } from 'x';\n", "import z from 'z';\n").is_none());
    }

    #[test]
    fn moved_lines_take_the_other_change_along() {
        let got = plain("a.py", "a()\nb()\n", "    a()\n    b()\n", "a()\nb(1)\n");
        assert_eq!(got[0].as_ref().map(|a| (a.text.as_str(), a.sure)), Some(("    a()\n    b(1)\n", true)));
        let got = plain("a.py", "    a()\n", "a()\n", "    a()\n    b()\n");
        assert_eq!(got[0].as_ref().unwrap().text, "a()\nb()\n");
    }

    #[test]
    fn what_cannot_be_known_is_left_alone() {
        assert!(plain("a.go", "x := 1\n", "x := 2\n", "x := 3\n")[0].is_none());
        assert!(plain("a.txt", "", "one\n", "two\n")[0].is_none());
        let near = plain("a.txt", "a\nb\nc\n", "A one\nb\nc\n", "a\nB two\nc\n");
        assert_eq!(near[0].as_ref().map(|a| (a.text.as_str(), a.sure)), Some(("A one\nB two\n", false)));
    }

    #[test]
    fn whole_files_resolve_and_are_remembered() {
        let (r, _f) = crate::vcs::tests::repo("known");
        crate::vcs::tests::save(&r, ".gitignore", "a\n", "base");
        r.create_branch("side").unwrap();
        crate::vcs::tests::save(&r, ".gitignore", "a\nc\n", "side");
        r.checkout("main").unwrap();
        crate::vcs::tests::save(&r, ".gitignore", "a\nb\n", "main");
        crate::vcs::tests::save(&r, "x", "1\n", "x");
        r.merge("side").unwrap();
        assert_eq!(r.outlook(None, ".gitignore").unwrap(), Outlook { total: 1, sure: 1, answered: 1, ..Default::default() });
        let report = r.resolve_known(None, false, true).unwrap();
        assert_eq!((report[0].left, std::fs::read_to_string(r.root.join(".gitignore")).unwrap().as_str()), (0, "a\nb\nc\n"));
        // Another answer by hand, which git keeps in mind for the next time the same thing collides.
        r.unresolve(".gitignore").unwrap();
        r.resolve_with(".gitignore", "a\nmine\n").unwrap();
        r.continue_operation().unwrap();
        r.reset("HEAD^", "--hard").unwrap();
        r.merge("side").unwrap();
        assert!(r.outlook(None, ".gitignore").unwrap().remembered);
        r.resolve_known(None, false, true).unwrap();
        assert_eq!(std::fs::read_to_string(r.root.join(".gitignore")).unwrap(), "a\nmine\n");
    }

    #[test]
    fn the_file_is_put_together_again() {
        let (b, o, t) = ("1\n2\n3\n4\n5\n", "1\nx\n3\n4\n5\n", "1\ny\n3\n4\nfive\n");
        assert_eq!(assemble(b, o, t, |_| Some("both\n".into())), "1\nboth\n3\n4\nfive\n");
        assert_eq!(assemble(b, o, t, |_| None), "1\nx\n3\n4\nfive\n");
    }
}
