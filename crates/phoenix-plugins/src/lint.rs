//! Project Linters: runs the checkers a project already uses and puts what they say into Problems.
//!
//! A linter's configuration is code of the project, so nothing runs until the user asks once. From then on, and until
//! Phoenix closes, saving a file checks that file.
use crate::kit::{App, Plugin, count, ui};
use anyhow::Result;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Default)]
pub struct Lint {
    results: BTreeMap<String, Outcome>,
    allowed: bool,
    running: usize,
}

#[derive(Debug, Clone, Default)]
struct Outcome {
    problems: Vec<Problem>,
    error: String,
    took: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    pub file: String,
    pub line: usize,
    pub message: String,
    pub severity: &'static str,
}

struct Linter {
    name: &'static str,
    program: &'static str,
    /// For the whole project. `{files}` stands for the files with `endings`.
    all: &'static [&'static str],
    /// For one file, when it is quick enough to run after each save.
    one: &'static [&'static str],
    endings: &'static [&'static str],
    /// It takes part when one of these exists, or always when files of its kind do and this is empty.
    signs: &'static [&'static str],
    read: fn(&str, &str) -> Vec<Problem>,
}

const LINTERS: [Linter; 9] = [
    Linter { name: "golangci-lint", program: "golangci-lint", all: &["run", "--output.json.path", "stdout", "--show-stats=false", "./..."], one: &[], endings: &["go"], signs: &[".golangci.yml", ".golangci.yaml", ".golangci.toml"], read: golangci },
    Linter { name: "go vet", program: "go", all: &["vet", "./..."], one: &[], endings: &["go"], signs: &["go.mod"], read: lines },
    Linter { name: "Ruff", program: "ruff", all: &["check", "--output-format", "json", "."], one: &["check", "--output-format", "json", "{file}"], endings: &["py"], signs: &[], read: ruff },
    Linter { name: "ESLint", program: "node_modules/.bin/eslint", all: &["-f", "json", "."], one: &["-f", "json", "{file}"], endings: &["js", "jsx", "ts", "tsx", "mjs", "vue", "svelte"], signs: &["eslint.config.js", "eslint.config.mjs", "eslint.config.ts", ".eslintrc.json", ".eslintrc.js", ".eslintrc.cjs"], read: eslint },
    Linter { name: "TypeScript", program: "node_modules/.bin/tsc", all: &["--noEmit", "--pretty", "false"], one: &[], endings: &["ts", "tsx"], signs: &["tsconfig.json"], read: tsc },
    Linter { name: "Clippy", program: "cargo", all: &["clippy", "--workspace", "--message-format", "json", "-q"], one: &[], endings: &["rs"], signs: &["Cargo.toml"], read: clippy },
    Linter { name: "ShellCheck", program: "shellcheck", all: &["-f", "gcc", "{files}"], one: &["-f", "gcc", "{file}"], endings: &["sh", "bash"], signs: &[], read: lines },
    Linter { name: "Hadolint", program: "hadolint", all: &["-f", "gnu", "{files}"], one: &["-f", "gnu", "{file}"], endings: &["Dockerfile"], signs: &[], read: lines },
    Linter { name: "actionlint", program: "actionlint", all: &["-oneline"], one: &[], endings: &[], signs: &[".github/workflows"], read: lines },
];

fn severity(word: &str) -> &'static str {
    match word.trim().to_lowercase().as_str() { "error" | "2" | "fatal" => "error", "note" | "info" | "style" | "help" => "info", _ => "warning" }
}

/// `file:line:column: severity: message`, the way compilers write.
pub fn lines(out: &str, _: &str) -> Vec<Problem> {
    out.lines()
        .filter_map(|l| {
            let l = l.trim_start_matches("vet: ").trim_start_matches("hadolint:");
            let mut parts = l.splitn(3, ':');
            let (file, line, rest) = (parts.next()?.trim(), parts.next()?.trim().parse().ok()?, parts.next()?);
            let rest = rest.split_once(':').filter(|r| r.0.trim().parse::<u32>().is_ok()).map_or(rest, |r| r.1).trim();
            let (severity, message) = match rest.split_once(':') { Some((w, m)) if ["error", "warning", "note", "info", "style"].contains(&w.trim()) => (severity(w), m.trim()), _ => ("warning", rest) };
            (!file.is_empty() && !message.is_empty()).then(|| Problem { file: file.trim_start_matches("./").into(), line, message: message.into(), severity })
        })
        .collect()
}

/// `file(line,column): error TS2322: message`
pub fn tsc(out: &str, _: &str) -> Vec<Problem> {
    out.lines().filter_map(|l| {
        let (place, message) = l.split_once("): ")?;
        let (file, at) = place.rsplit_once('(')?;
        let (word, _) = message.split_once(' ')?;
        Some(Problem { file: file.into(), line: at.split(',').next()?.parse().ok()?, message: message.split_once(": ").map_or(message, |m| m.1).into(), severity: severity(word) })
    }).collect()
}

fn json_of(out: &str) -> Value {
    // Some print a line of text before or after.
    serde_json::from_str(out).ok().or_else(|| out.lines().find_map(|l| serde_json::from_str(l).ok())).unwrap_or_default()
}

pub fn golangci(out: &str, _: &str) -> Vec<Problem> {
    json_of(out)["Issues"].as_array().into_iter().flatten().filter_map(|i| Some(Problem { file: i["Pos"]["Filename"].as_str()?.into(), line: i["Pos"]["Line"].as_u64()? as usize, message: format!("{} ({})", i["Text"].as_str()?, i["FromLinter"].as_str().unwrap_or_default()), severity: if i["Severity"] == "error" || i["FromLinter"] == "typecheck" { "error" } else { "warning" } })).collect()
}

fn within(path: &str, root: &str) -> String {
    path.strip_prefix(root).map_or(path, |p| p.trim_start_matches('/')).to_string()
}

pub fn ruff(out: &str, root: &str) -> Vec<Problem> {
    json_of(out).as_array().into_iter().flatten().filter_map(|i| Some(Problem { file: within(i["filename"].as_str()?, root), line: i["location"]["row"].as_u64()? as usize, message: format!("{} ({})", i["message"].as_str()?, i["code"].as_str().unwrap_or("syntax")), severity: if i["code"].is_null() || i["code"] == "invalid-syntax" { "error" } else { "warning" } })).collect()
}

pub fn eslint(out: &str, root: &str) -> Vec<Problem> {
    json_of(out).as_array().into_iter().flatten().flat_map(|f| {
        let file = within(f["filePath"].as_str().unwrap_or_default(), root);
        f["messages"].as_array().cloned().unwrap_or_default().into_iter().filter_map(move |m| Some(Problem { file: file.clone(), line: m["line"].as_u64().unwrap_or(1) as usize, message: match m["ruleId"].as_str() { Some(rule) => format!("{} ({rule})", m["message"].as_str()?), None => m["message"].as_str()?.into() }, severity: if m["severity"] == 2 { "error" } else { "warning" } }))
    }).collect()
}

pub fn clippy(out: &str, root: &str) -> Vec<Problem> {
    let mut seen = BTreeSet::new();
    out.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|v| v["reason"] == "compiler-message").filter_map(|v| {
        let m = &v["message"];
        let span = m["spans"].as_array()?.iter().find(|s| s["is_primary"] == true)?;
        let p = Problem { file: within(span["file_name"].as_str()?, root), line: span["line_start"].as_u64()? as usize, message: m["message"].as_str()?.into(), severity: severity(m["level"].as_str()?) };
        seen.insert((p.file.clone(), p.line, p.message.clone())).then_some(p)
    }).collect()
}

fn installed(program: &str, root: &Path) -> bool {
    if program.contains('/') { return root.join(program).is_file() }
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(program).is_file()))
}

fn fits(linter: &Linter, file: &str) -> bool {
    let name = file.rsplit('/').next().unwrap_or(file);
    linter.endings.iter().any(|e| name == *e || name.rsplit_once('.').is_some_and(|n| n.1 == *e))
}

/// Linters this project uses, and those that would fit but are missing.
fn choose(root: &Path, files: &[String]) -> (Vec<&'static Linter>, Vec<&'static str>) {
    let mut missing = Vec::new();
    let mut use_ = Vec::new();
    for l in &LINTERS {
        let wanted = if l.signs.is_empty() { files.iter().any(|f| fits(l, f)) } else { l.signs.iter().any(|s| root.join(s).exists()) };
        // The larger one runs `go vet` itself.
        if !wanted || (l.name == "go vet" && use_.iter().any(|u: &&Linter| u.name == "golangci-lint")) { continue }
        if installed(l.program, root) { use_.push(l) } else { missing.push(l.name) }
    }
    (use_, missing)
}

fn run(l: &Linter, root: &Path, args: &[&str], files: &[String]) -> Outcome {
    let start = std::time::Instant::now();
    let mut full: Vec<String> = Vec::new();
    for a in args { if *a == "{files}" { full.extend(files.iter().filter(|f| fits(l, f)).take(400).cloned()) } else if *a == "{file}" { full.extend(files.first().cloned()) } else { full.push(a.to_string()) } }
    let program: PathBuf = if l.program.contains('/') { root.join(l.program) } else { l.program.into() };
    let out = match Command::new(program).args(&full).current_dir(root).stdin(Stdio::null()).output() { Ok(out) => out, Err(e) => return Outcome { error: e.to_string(), ..Default::default() } };
    let (text, more) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let whole = root.to_string_lossy();
    let mut problems = (l.read)(&text, &whole);
    // `go vet` speaks on the other channel.
    if problems.is_empty() && l.name == "go vet" { problems = (l.read)(&more, &whole) }
    let failed = !out.status.success() && problems.is_empty();
    Outcome { error: if failed { more.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("it stopped without a word").to_string() } else { String::new() }, problems, took: start.elapsed().as_millis() as u64 }
}

impl Lint {
    fn all(&mut self, app: &mut App) -> Result<()> {
        let (root, files) = (app.root()?, app.files()?);
        let files: Vec<String> = files.into_iter().filter(|f| !f.split('/').any(|p| p == "node_modules" || p == "vendor")).collect();
        let (chosen, _) = choose(&root, &files);
        if self.running > 0 { return Ok(()) }
        self.allowed = true;
        self.running = chosen.len();
        for l in chosen {
            let (root, files) = (root.clone(), files.clone());
            app.work(move || answer(l.name, "", run(l, &root, l.all, &files)));
        }
        app.show(self, "lint")
    }

    /// Problems by file, from every linter together, because each file is told as a whole.
    fn publish(&self, app: &App, files: BTreeSet<String>) {
        for file in files {
            let items = self.results.iter().flat_map(|(name, o)| o.problems.iter().filter(|p| p.file == file).map(move |p| (p.line, format!("{} [{name}]", p.message), p.severity))).collect();
            app.problems(&file, items);
        }
    }
}

fn answer(name: &str, one: &str, o: Outcome) -> Value {
    json!({ "name": name, "one": one, "error": o.error, "took": o.took, "problems": o.problems.into_iter().take(3000).map(|p| json!([p.file, p.line, p.message, p.severity])).collect::<Vec<_>>() })
}

impl Plugin for Lint {
    fn panel(&mut self, app: &mut App, _: &str) -> Result<Value> {
        let (root, files) = (app.root()?, app.files()?);
        let (chosen, missing) = choose(&root, &files);
        let mut rows = vec![ui::bar(vec![ui::primary(if self.running > 0 { "Running…" } else { "Run all" }, "all", Value::Null)])];
        if chosen.is_empty() { rows.push(ui::muted("No linter that this project uses is installed.")) }
        else if !self.allowed { rows.push(ui::muted("These run the project's own configuration. After the first run, saving a file checks it.")) }
        for l in chosen {
            match self.results.get(l.name) {
                None => rows.push(ui::row(l.name, if self.running > 0 { "running" } else { "" }, "more", "", Value::Null)),
                Some(o) if !o.error.is_empty() => { rows.push(ui::tone(ui::row(l.name, "did not run", "close", "", Value::Null), "bad")); rows.push(ui::muted(o.error.clone())) }
                Some(o) if o.problems.is_empty() => rows.push(ui::tone(ui::row(l.name, format!("clean, {:.1} s", o.took as f64 / 1000.), "check", "", Value::Null), "good")),
                Some(o) => {
                    rows.push(ui::heading(format!("{}: {}", l.name, count(o.problems.len(), "problem"))));
                    rows.extend(o.problems.iter().take(200).map(|p| ui::tone(ui::row(&p.message, format!("{}:{}", p.file, p.line), if p.severity == "error" { "problems" } else { "warning" }, "open", json!([p.file, p.line])), match p.severity { "error" => "bad", "warning" => "waiting", _ => "" })));
                }
            }
        }
        if !missing.is_empty() { rows.push(ui::muted(format!("Fits this project but is not installed: {}", missing.join(", ")))) }
        Ok(ui::column(rows))
    }

    fn action(&mut self, app: &mut App, name: &str, value: &Value) -> Result<()> {
        match name { "open" => app.open(value[0].as_str().unwrap_or_default(), value[1].as_u64().map(|l| l as usize)), _ => self.all(app) }
    }

    fn event(&mut self, app: &mut App, name: &str, path: &str) -> Result<()> {
        if name != "saved" || !self.allowed { return Ok(()) }
        let root = app.root()?;
        for l in LINTERS.iter().filter(|l| !l.one.is_empty() && fits(l, path) && self.results.contains_key(l.name)) {
            let (root, path) = (root.clone(), path.to_string());
            app.work(move || answer(l.name, &path, run(l, &root, l.one, std::slice::from_ref(&path))));
        }
        Ok(())
    }

    fn command(&mut self, app: &mut App, _: &str, _: &Value) -> Result<()> {
        app.reveal("lint");
        self.all(app)
    }

    fn done(&mut self, app: &mut App, v: Value) -> Result<()> {
        let (name, one) = (v["name"].as_str().unwrap_or_default().to_string(), v["one"].as_str().unwrap_or_default());
        let found: Vec<Problem> = v["problems"].as_array().into_iter().flatten().filter_map(|p| Some(Problem { file: p[0].as_str()?.into(), line: p[1].as_u64()? as usize, message: p[2].as_str()?.into(), severity: severity(p[3].as_str()?) })).collect();
        let own = self.results.entry(name).or_default();
        let mut files: BTreeSet<String> = own.problems.iter().chain(&found).map(|p| p.file.clone()).collect();
        if one.is_empty() {
            self.running = self.running.saturating_sub(1);
            *own = Outcome { problems: found, error: v["error"].as_str().unwrap_or_default().into(), took: v["took"].as_u64().unwrap_or(0) };
        } else {
            files = [one.to_string()].into();
            own.problems.retain(|p| p.file != one);
            own.problems.extend(found);
        }
        self.publish(app, files);
        app.show(self, "lint")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn understands_what_linters_say() {
        let first = |p: Vec<Problem>| p.into_iter().next().map(|p| format!("{}:{} {} {}", p.file, p.line, p.severity, p.message)).unwrap_or_default();
        assert_eq!(first(lines("# pkg\n./a.go:3:2: x declared and not used\n", "")), "a.go:3 warning x declared and not used");
        assert_eq!(first(lines("a.sh:4:9: warning: Quote this [SC2086]", "")), "a.sh:4 warning Quote this [SC2086]");
        assert_eq!(first(tsc("src/a.ts(7,3): error TS2322: Type 'string' is wrong.", "")), "src/a.ts:7 error Type 'string' is wrong.");
        assert_eq!(first(golangci(r#"{"Issues":[{"FromLinter":"errcheck","Text":"not checked","Pos":{"Filename":"a.go","Line":9}}]}"#, "")), "a.go:9 warning not checked (errcheck)");
        assert_eq!(first(ruff(r#"[{"code":"F401","message":"unused","filename":"/p/a.py","location":{"row":1}}]"#, "/p")), "a.py:1 warning unused (F401)");
        assert_eq!(first(eslint(r#"[{"filePath":"/p/a.js","messages":[{"ruleId":"no-undef","severity":2,"message":"x","line":5}]}]"#, "/p")), "a.js:5 error x (no-undef)");
        assert_eq!(first(clippy(r#"{"reason":"compiler-message","message":{"message":"m","level":"warning","spans":[{"is_primary":true,"file_name":"src/a.rs","line_start":2}]}}"#, "")), "src/a.rs:2 warning m");
        assert!(LINTERS.iter().all(|l| l.name == "actionlint" || !l.endings.is_empty()));
    }
}
