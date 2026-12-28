//! Dependencies: what a project builds on, which of it is old, and which has known holes. Versions come from each
//! language's own registry and holes from osv.dev, both only when asked: names of packages leave the computer then.
use crate::kit::{App, Plugin, count, fetch, ui};
use anyhow::{Result, anyhow};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Default)]
pub struct Deps {
    list: Vec<Dep>,
    looked: bool,
    asked: bool,
    busy: bool,
    latest: BTreeMap<String, String>,
    holes: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Dep {
    /// As osv.dev calls it: `Go`, `npm`, `crates.io`, `PyPI`.
    pub kind: &'static str,
    pub name: String,
    pub version: String,
    pub file: String,
    pub line: usize,
    pub dev: bool,
}

impl Dep {
    fn key(&self) -> String {
        format!("{} {}", self.kind, self.name)
    }
}

/// `^1.2.3`, `>=1.2, <2`, `~> 1.2` as the version they start from.
fn plain(version: &str) -> String {
    let start = version.trim().trim_start_matches(|c: char| !c.is_ascii_digit());
    start.split(|c: char| !(c.is_ascii_alphanumeric() || ".-+".contains(c))).next().unwrap_or_default().to_string()
}

/// Dependencies a file names itself. `lock` gives the versions that are really installed.
pub fn read(file: &str, text: &str, lock: &BTreeMap<String, String>) -> Vec<Dep> {
    let name = file.rsplit('/').next().unwrap_or(file);
    let mut out = Vec::new();
    let mut add = |kind, name: &str, version: &str, line: usize, dev| {
        let version = lock.get(name).cloned().unwrap_or_else(|| if kind == "Go" { version.trim_start_matches('v').to_string() } else { plain(version) });
        out.push(Dep { kind, name: name.to_string(), version, file: file.to_string(), line: line + 1, dev });
    };
    match name {
        "go.mod" => {
            let mut block = String::new();
            for (i, line) in text.lines().enumerate() {
                let (code, note) = line.split_once("//").unwrap_or((line, ""));
                let words: Vec<&str> = code.split_whitespace().collect();
                match words[..] {
                    [word, "("] => block = word.to_string(),
                    [")"] => block.clear(),
                    [module, version] if block == "require" && note.trim() != "indirect" => add("Go", module, version, i, false),
                    ["require", module, version] if note.trim() != "indirect" => add("Go", module, version, i, false),
                    _ => {}
                }
            }
        }
        "package.json" => {
            let Ok(v) = serde_json::from_str::<Value>(text) else { return out };
            for (part, dev) in [("dependencies", false), ("devDependencies", true), ("optionalDependencies", false)] {
                for (name, version) in v[part].as_object().into_iter().flatten() {
                    let version = version.as_str().unwrap_or_default();
                    // Folders, repositories and workspaces have no version to compare.
                    if version.contains(':') || version == "*" { continue }
                    let line = text.lines().position(|l| l.trim_start().starts_with(&format!("\"{name}\""))).unwrap_or(0);
                    add("npm", name, version, line, dev);
                }
            }
        }
        "Cargo.toml" => {
            let table = Regex::new(r"^\[(?:.*\.)?(?P<dev>dev-|build-)?dependencies(?:\.(?P<name>[\w-]+))?\]").unwrap();
            let entry = Regex::new(r#"^(?P<name>[\w-]+)\s*=\s*(?:"(?P<v>[^"]+)"|\{.*?\bversion\s*=\s*"(?P<w>[^"]+)")"#).unwrap();
            let (mut inside, mut dev) = (false, false);
            for (i, line) in text.lines().enumerate() {
                if line.starts_with('[') {
                    let c = table.captures(line);
                    (inside, dev) = (c.as_ref().is_some_and(|c| c.name("name").is_none()), c.is_some_and(|c| c.name("dev").is_some()));
                } else if inside && let Some(c) = entry.captures(line) {
                    add("crates.io", &c["name"], c.name("v").or(c.name("w")).map_or("", |v| v.as_str()), i, dev);
                }
            }
        }
        "pyproject.toml" => {
            let entry = Regex::new(r#"^\s*["'](?P<name>[A-Za-z0-9._-]+)(?:\[[^\]]*\])?\s*(?P<v>[<>=~!][^;"']*)?"#).unwrap();
            let mut inside = false;
            for (i, line) in text.lines().enumerate() {
                let start = line.trim_start().starts_with("dependencies") && line.contains('[');
                let rest = if start { inside = true; line.split_once('[').map_or("", |l| l.1) } else { line };
                if inside {
                    for piece in rest.split("\",") { let piece = if piece.contains('"') { piece } else { continue }; if let Some(c) = entry.captures(piece) { add("PyPI", &c["name"], c.name("v").map_or("", |v| v.as_str()), i, false) } }
                    if rest.trim_end().ends_with(']') { inside = false }
                }
            }
        }
        _ if name.starts_with("requirements") && name.ends_with(".txt") => {
            let entry = Regex::new(r"^(?P<name>[A-Za-z0-9._-]+)(?:\[[^\]]*\])?\s*(?P<v>[<>=~!]=?[^;#]*)?").unwrap();
            for (i, line) in text.lines().enumerate().filter(|(_, l)| !l.starts_with(['#', '-']) && !l.trim().is_empty() && !l.contains("://")) {
                if let Some(c) = entry.captures(line) { add("PyPI", &c["name"], c.name("v").map_or("", |v| v.as_str()), i, false) }
            }
        }
        _ => {}
    }
    out
}

/// Installed versions from the lock file beside a manifest.
fn lock(folder: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some(v) = std::fs::read(folder.join("package-lock.json")).ok().and_then(|t| serde_json::from_slice::<Value>(&t).ok()) {
        for (path, package) in v["packages"].as_object().into_iter().flatten() {
            if let (Some(name), Some(version)) = (path.strip_prefix("node_modules/").filter(|n| !n.contains("/node_modules/")), package["version"].as_str()) { out.insert(name.to_string(), version.to_string()); }
        }
    }
    if let Some(text) = folder.ancestors().take(4).find_map(|f| std::fs::read_to_string(f.join("Cargo.lock")).ok()) {
        for part in text.split("[[package]]").skip(1) {
            let field = |k: &str| part.lines().find_map(|l| l.strip_prefix(k)).map(|v| v.trim_matches([' ', '=', '"']).to_string());
            if let (Some(name), Some(version)) = (field("name"), field("version")) { out.insert(name, version); }
        }
    }
    out
}

fn latest(kind: &str, name: &str) -> Option<String> {
    let json = |url: String| serde_json::from_str::<Value>(&fetch(&url)?).ok();
    match kind {
        // Capital letters are written with a mark, because some file systems do not tell them apart.
        "Go" => Some(json(format!("https://proxy.golang.org/{}/@latest", name.chars().map(|c| if c.is_ascii_uppercase() { format!("!{}", c.to_ascii_lowercase()) } else { c.to_string() }).collect::<String>()))?["Version"].as_str()?.trim_start_matches('v').to_string()),
        "npm" => json(format!("https://registry.npmjs.org/{}/latest", name.replace('/', "%2F")))?["version"].as_str().map(str::to_string),
        "PyPI" => json(format!("https://pypi.org/pypi/{name}/json"))?["info"]["version"].as_str().map(str::to_string),
        _ => {
            let low = name.to_lowercase();
            let place = match low.len() { 1 => format!("1/{low}"), 2 => format!("2/{low}"), 3 => format!("3/{}/{low}", &low[..1]), _ => format!("{}/{}/{low}", &low[..2], &low[2..4]) };
            let text = fetch(&format!("https://index.crates.io/{place}"))?;
            text.lines().rev().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|v| v["yanked"] != true).filter_map(|v| v["vers"].as_str().map(str::to_string)).find(|v| !v.contains('-'))
        }
    }
}

fn numbers(version: &str) -> Vec<u64> {
    version.split(['-', '+']).next().unwrap_or_default().split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

/// `major`, `minor` or nothing: how far behind.
pub fn behind(own: &str, latest: &str) -> Option<&'static str> {
    let (mut a, mut b) = (numbers(own), numbers(latest));
    a.resize(3, 0);
    b.resize(3, 0);
    (!own.is_empty() && b > a).then(|| if b[0] > a[0] || (a[0] == 0 && b[1] > a[1]) { "major" } else { "minor" })
}

fn holes(list: &[Dep]) -> Option<Vec<Vec<String>>> {
    let mut out = Vec::new();
    for part in list.chunks(500) {
        let queries: Vec<Value> = part.iter().map(|d| json!({ "package": { "name": d.name, "ecosystem": d.kind }, "version": d.version })).collect();
        let mut child = Command::new("curl").args(["-sSf", "--max-time", "30", "-H", "Content-Type: application/json", "-d", "@-", "https://api.osv.dev/v1/querybatch"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        std::io::Write::write_all(&mut child.stdin.take()?, json!({ "queries": queries }).to_string().as_bytes()).ok()?;
        let answer: Value = serde_json::from_slice(&child.wait_with_output().ok()?.stdout).ok()?;
        out.extend(answer["results"].as_array()?.iter().map(|r| r["vulns"].as_array().into_iter().flatten().filter_map(|v| v["id"].as_str().map(str::to_string)).collect::<Vec<_>>()));
    }
    Some(out)
}

impl Deps {
    fn look(&mut self, app: &mut App) -> Result<()> {
        let root = app.root()?;
        self.list.clear();
        for file in app.files()? {
            let name = file.rsplit('/').next().unwrap_or(&file);
            let wanted = ["go.mod", "package.json", "Cargo.toml", "pyproject.toml"].contains(&name) || (name.starts_with("requirements") && name.ends_with(".txt"));
            if wanted && !file.split('/').any(|p| ["node_modules", "vendor", "testdata", "fixtures"].contains(&p)) && let Ok(text) = std::fs::read_to_string(root.join(&file)) {
                self.list.extend(read(&file, &text, &lock(root.join(&file).parent().unwrap_or(&root))));
            }
        }
        self.looked = true;
        Ok(())
    }

    fn ask(&mut self, app: &App) {
        if self.busy || self.list.is_empty() { return }
        (self.busy, self.asked) = (true, true);
        let list = self.list.clone();
        app.work(move || {
            let mut names: Vec<(&str, &str)> = list.iter().map(|d| (d.kind, d.name.as_str())).collect();
            names.sort_unstable();
            names.dedup();
            let next = std::sync::atomic::AtomicUsize::new(0);
            let latest: serde_json::Map<String, Value> = std::thread::scope(|scope| {
                let work: Vec<_> = (0..8).map(|_| scope.spawn(|| {
                    let mut out = Vec::new();
                    while let Some((kind, name)) = names.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                        if let Some(v) = latest(kind, name) { out.push((format!("{kind} {name}"), json!(v))) }
                    }
                    out
                })).collect();
                work.into_iter().flat_map(|w| w.join().unwrap_or_default()).collect()
            });
            let with: Vec<Dep> = list.into_iter().filter(|d| !d.version.is_empty()).collect();
            let found = holes(&with);
            let holes: Option<serde_json::Map<String, Value>> = found.map(|f| with.iter().zip(f).filter(|(_, ids)| !ids.is_empty()).map(|(d, ids)| (d.key(), json!(ids))).collect());
            json!({ "latest": latest, "holes": holes })
        });
    }
}

impl Plugin for Deps {
    fn panel(&mut self, app: &mut App, _: &str) -> Result<Value> {
        if !self.looked { self.look(app)? }
        if self.list.is_empty() {
            return Ok(ui::muted("No go.mod, package.json, Cargo.toml, pyproject.toml or requirements.txt with dependencies here."));
        }
        let old = self.list.iter().filter(|d| self.latest.get(&d.key()).is_some_and(|l| behind(&d.version, l).is_some())).count();
        let mut rows = vec![
            ui::bar(vec![ui::primary(if self.busy { "Asking…" } else { "Check versions and known holes" }, "ask", Value::Null)]),
            ui::muted(if self.asked && !self.busy { format!("{}, {old} with a newer version, {} with known holes", count(self.list.len(), "dependency").replace("dependencys", "dependencies"), self.holes.len()) } else { "Asks the public registries and osv.dev, which sends them the names and versions below.".into() }),
        ];
        let mut list: Vec<&Dep> = self.list.iter().collect();
        list.sort_by_key(|d| (d.file.clone(), !self.holes.contains_key(&d.key()), self.latest.get(&d.key()).and_then(|l| behind(&d.version, l)).map_or(2, |b| (b == "minor") as u8), d.dev, d.line));
        let mut file = "";
        for d in list.into_iter().take(800) {
            if d.file != file {
                file = &d.file;
                rows.push(ui::heading(file));
            }
            let newer = self.latest.get(&d.key()).filter(|l| behind(&d.version, l).is_some());
            let bad = self.holes.get(&d.key());
            let mut detail = if d.version.is_empty() { "any version".to_string() } else { d.version.clone() };
            if let Some(l) = newer { detail += &format!(" → {l}") }
            if let Some(ids) = bad { detail += &format!(" · {}", count(ids.len(), "known hole")) }
            let row = ui::row(&d.name, detail, if bad.is_some() { "problems" } else { "package" }, "open", json!([d.file, d.line]));
            let major = newer.is_some_and(|l| behind(&d.version, l) == Some("major"));
            let row = ui::tone(row, if bad.is_some() { "bad" } else if major { "waiting" } else { "" });
            rows.push(if bad.is_some() { let mut r = ui::tools(row, &[("info", "Read about it", "hole")]); r["value"] = json!([d.file, d.line, d.key()]); r } else { row });
        }
        Ok(ui::column(rows))
    }

    fn action(&mut self, app: &mut App, name: &str, value: &Value) -> Result<()> {
        match name {
            "open" => app.open(value[0].as_str().unwrap_or_default(), value[1].as_u64().map(|l| l as usize)),
            "hole" => {
                let ids = self.holes.get(value[2].as_str().unwrap_or_default()).cloned().unwrap_or_default();
                let pick = if ids.len() == 1 { Some(0) } else { app.pick("Known holes", &ids.iter().map(|i| (i.clone(), String::new())).collect::<Vec<_>>())? };
                match pick { Some(i) => app.browse(&format!("https://osv.dev/vulnerability/{}", ids[i])), None => Ok(()) }
            }
            _ => { self.ask(app); app.show(self, "deps") }
        }
    }

    fn event(&mut self, app: &mut App, _: &str, path: &str) -> Result<()> {
        if self.looked && (path.is_empty() || ["go.mod", "package.json", "Cargo.toml", "pyproject.toml"].iter().any(|n| path.ends_with(n))) {
            let before = self.list.clone();
            self.look(app)?;
            if before != self.list { app.show(self, "deps")? }
        }
        Ok(())
    }

    fn command(&mut self, app: &mut App, _: &str, _: &Value) -> Result<()> {
        self.look(app)?;
        self.ask(app);
        app.reveal("deps");
        app.show(self, "deps")
    }

    fn done(&mut self, app: &mut App, answer: Value) -> Result<()> {
        self.busy = false;
        self.latest = serde_json::from_value(answer["latest"].clone()).unwrap_or_default();
        match serde_json::from_value(answer["holes"].clone()) {
            Ok(holes) => self.holes = holes,
            Err(_) => app.fail("osv.dev did not answer, so known holes are not shown"),
        }
        if self.latest.is_empty() { return Err(anyhow!("The registries did not answer. Is there a connection?")) }
        app.show(self, "deps")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_manifests() {
        let none = BTreeMap::new();
        let names = |file: &str, text: &str| read(file, text, &none).into_iter().map(|d| format!("{} {} {}{}", d.name, d.version, d.line, if d.dev { " dev" } else { "" })).collect::<Vec<_>>();
        assert_eq!(names("go.mod", "module a\nrequire b.c/d v1.2.3\nrequire (\n\tx/y v0.1.0\n\tz v2.0.0 // indirect\n)\n"), ["b.c/d 1.2.3 2", "x/y 0.1.0 4"]);
        assert_eq!(names("package.json", "{\n \"dependencies\": {\n  \"react\": \"^19.1.0\",\n  \"own\": \"workspace:*\"\n },\n \"devDependencies\": {\n  \"vite\": \"~7.0\"\n }\n}"), ["react 19.1.0 3", "vite 7.0 7 dev"]);
        assert_eq!(names("Cargo.toml", "[package]\nname = \"a\"\n[dependencies]\nserde = { version = \"1\", features = [] }\nlog = \"0.4\"\nown = { path = \"x\" }\n[dev-dependencies]\nt = \"2.1\"\n"), ["serde 1 4", "log 0.4 5", "t 2.1 8 dev"]);
        assert_eq!(names("requirements.txt", "# x\nDjango>=5.1,<6 # web\nrequests[socks]==2.32.0\n-r other.txt\n"), ["Django 5.1 2", "requests 2.32.0 3"]);
        assert_eq!(names("pyproject.toml", "[project]\nname = \"x\"\ndependencies = [\n  \"httpx>=0.28\",\n  \"rich\",\n]\n"), ["httpx 0.28 4", "rich  5"]);
        assert_eq!((behind("1.2.3", "2.0.0"), behind("1.2.3", "1.3.0"), behind("1.2.3", "1.2.3"), behind("0.1.0", "0.2.0"), behind("", "1.0.0")), (Some("major"), Some("minor"), None, Some("major"), None));
    }
}
