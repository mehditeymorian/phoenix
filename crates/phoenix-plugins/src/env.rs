//! Environment Files: colours and checks for `.env`, every variable of the project in one window, completion where
//! code asks for one.
use crate::kit::{App, Marks, Plugin, count, ui};
use anyhow::{Result, anyhow};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub key: String,
    pub value: String,
    /// From 1.
    pub line: usize,
    last: usize,
    name: Range<usize>,
}

#[derive(Default, Debug)]
pub struct File {
    pub entries: Vec<Entry>,
    comments: Vec<(usize, Range<usize>)>,
    pub problems: Vec<(usize, String, &'static str)>,
}

/// Reads what the common dotenv libraries agree on: `export`, quotes, escapes, values over several lines, comments.
pub fn read(text: &str) -> File {
    let mut file = File::default();
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let (line, number) = (lines[i], i + 1);
        i += 1;
        let start = line.len() - line.trim_start().len();
        if line.trim().is_empty() {
            continue;
        }
        if line[start..].starts_with('#') {
            file.comments.push((number, start..line.len()));
            continue;
        }
        let Some(equals) = line.find('=') else {
            file.problems.push((number, "This is neither KEY=value nor a comment".into(), "error"));
            continue;
        };
        let name = line[start..equals].strip_prefix("export ").map_or(start, |n| start + 7 + n.len() - n.trim_start().len());
        let key = line[name..equals].trim_end();
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-') || key.starts_with(|c: char| c.is_ascii_digit()) {
            file.problems.push((number, format!("{key:?} is not a name a program can ask for"), "error"));
            continue;
        }
        if name + key.len() != equals {
            file.problems.push((number, "Shells do not allow a space before =".into(), "warning"));
        }
        let raw = &line[equals + 1..];
        let trimmed = raw.trim_start();
        let value = match trimmed.chars().next() {
            Some(q @ ('"' | '\'' | '`')) => {
                let mut whole = trimmed[1..].to_string();
                let close = |t: &str| t.char_indices().find(|(at, c)| *c == q && (q != '"' || t[..*at].len() == t[..*at].trim_end_matches('\\').len())).map(|c| c.0);
                while close(&whole).is_none() && i < lines.len() {
                    whole.push('\n');
                    whole.push_str(lines[i]);
                    i += 1;
                }
                match close(&whole) {
                    Some(end) => { whole.truncate(end) }
                    None => {
                        file.problems.push((number, format!("The closing {q} is missing"), "error"));
                        i = number;
                        whole = trimmed[1..].to_string();
                    }
                }
                if q == '"' { whole.replace("\\n", "\n").replace("\\\"", "\"") } else { whole }
            }
            _ => {
                let end = raw.find(" #").unwrap_or(raw.len());
                if end < raw.len() {
                    file.comments.push((number, equals + 1 + end + 1..line.len()));
                }
                raw[..end].trim().to_string()
            }
        };
        if let Some(first) = file.entries.iter().find(|e| e.key == key) {
            file.problems.push((number, format!("{key} is already set on line {}. Most programs use the last one.", first.line), "warning"));
        }
        file.entries.push(Entry { key: key.to_string(), value, line: number, last: i.max(number), name: name..name + key.len() });
    }
    file
}

pub fn is_env(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name == ".env" || name.starts_with(".env.") || name.ends_with(".env") || name == ".envrc"
}

fn is_example(path: &str) -> bool {
    ["example", "sample", "template", "dist", "defaults"].iter().any(|w| path.rsplit('/').next().is_some_and(|n| n.contains(w)))
}

/// Ways to ask for a variable: Go, JavaScript, Python, Ruby, PHP, Java and Kotlin, Rust, C#, Swift, Elixir, Lua, C.
const ASKS: &str = r#"(?:(?:process|import\.meta|Bun)\.env\.|(?:process|import\.meta|Bun)\.env\[["']|os\.(?:Getenv|LookupEnv|getenv)\(\s*["']|os\.environ(?:\.get\(|\[)\s*["']|\bgetenv\(\s*["']|ENV(?:\[|\.fetch\()\s*["']|\$_ENV\[["']|System\.(?:getenv\(|get_env\()\s*"|env::var(?:_os)?\(\s*"|\benv!\(\s*"|option_env!\(\s*"|GetEnvironmentVariable\(\s*"|\.environment\["|Deno\.env\.get\(\s*["']|\{\{\$dotenv\s+)"#;

fn asks() -> &'static Regex {
    static ASK: OnceLock<Regex> = OnceLock::new();
    ASK.get_or_init(|| Regex::new(&format!("{ASKS}([A-Za-z_][A-Za-z0-9_]*)")).unwrap())
}

/// Set by the system or the shell, so nobody misses them in a file.
const KNOWN: &[&str] = &["PATH", "HOME", "USER", "SHELL", "PWD", "TMPDIR", "TEMP", "LANG", "TERM", "CI", "EDITOR", "HOSTNAME", "DEV", "PROD", "MODE", "SSR", "BASE_URL", "OUT_DIR", "CARGO_MANIFEST_DIR", "CARGO_PKG_VERSION", "CARGO_PKG_NAME"];

#[derive(Default)]
struct Variable {
    /// (file, line, value)
    set: Vec<(String, usize, String)>,
    used: Vec<(String, usize)>,
}

#[derive(Default)]
pub struct Env {
    show_values: bool,
    /// For completion, which must not wait for a search.
    known: BTreeMap<String, String>,
}

impl Env {
    fn files(app: &mut App) -> Result<Vec<String>> {
        // Ignored files are not in the index, and `.env` is nearly always ignored.
        let mut folders: Vec<String> = app.files()?.iter().filter_map(|f| f.rsplit_once('/').map(|d| d.0.to_string())).filter(|d| d.matches('/').count() < 3).collect();
        folders.push(String::new());
        folders.sort();
        folders.dedup();
        let root = app.root.clone().ok_or_else(|| anyhow!("open a project first"))?;
        let mut out = Vec::new();
        for folder in folders.iter().take(2000) {
            for entry in std::fs::read_dir(root.join(folder)).into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if is_env(&name) && entry.path().is_file() {
                    out.push(if folder.is_empty() { name } else { format!("{folder}/{name}") });
                }
            }
        }
        out.sort();
        Ok(out)
    }

    fn variables(&mut self, app: &mut App) -> Result<(Vec<String>, BTreeMap<String, Variable>)> {
        let files = Self::files(app)?;
        let mut all: BTreeMap<String, Variable> = BTreeMap::new();
        for file in &files {
            for e in read(&app.text(Some(file)).unwrap_or_default()).entries {
                all.entry(e.key).or_default().set.push((file.clone(), e.line, e.value));
            }
        }
        for (path, line, text) in app.search(&format!("{ASKS}[A-Za-z_]"), 5000)? {
            for found in asks().captures_iter(&text) {
                all.entry(found[1].to_string()).or_default().used.push((path.clone(), line));
            }
        }
        self.known = all.iter().map(|(k, v)| (k.clone(), v.set.first().map_or("not set in any file".into(), |s| s.0.clone()))).collect();
        Ok((files, all))
    }

    fn check(&self, app: &mut App, path: &str) -> Result<()> {
        if !is_env(path) {
            return Ok(());
        }
        let text = app.text(Some(path))?;
        let mut file = read(&text);
        // What the example promises and this file lacks.
        let folder = path.rsplit_once('/').map_or(String::new(), |f| format!("{}/", f.0));
        if path == format!("{folder}.env") {
            let example = [".env.example", ".env.sample", ".env.template", ".env.dist"].iter().map(|n| format!("{folder}{n}")).find(|p| app.root.as_ref().is_some_and(|r| r.join(p).is_file()));
            if let Some(example) = example {
                let missing: Vec<String> = read(&app.text(Some(&example))?).entries.into_iter().map(|e| e.key).filter(|k| !file.entries.iter().any(|e| e.key == *k)).collect();
                if !missing.is_empty() {
                    file.problems.push((1, format!("{} asks for {}, not set here", example.rsplit('/').next().unwrap_or_default(), missing.join(", ")), "warning"));
                }
            }
        }
        let mut marks = Marks::default();
        let lines: Vec<&str> = text.lines().collect();
        for (line, range) in &file.comments {
            marks.color(*line, range.clone(), "comment");
        }
        for e in &file.entries {
            marks.color(e.line, e.name.clone(), "field");
            for line in e.line..=e.last {
                let own = lines.get(line - 1).copied().unwrap_or_default();
                let from = if line == e.line { own.find('=').map_or(0, |i| i + 1) } else { 0 };
                let to = file.comments.iter().find(|c| c.0 == line).map_or(own.len(), |c| c.1.start);
                marks.color(line, from..to, if e.value.parse::<f64>().is_ok() { "number" } else { "string" });
            }
        }
        app.decorate(path, marks);
        app.problems(path, file.problems);
        Ok(())
    }
}

impl Plugin for Env {
    fn event(&mut self, app: &mut App, _: &str, path: &str) -> Result<()> {
        self.check(app, path)
    }

    fn command(&mut self, app: &mut App, id: &str, context: &Value) -> Result<()> {
        match id {
            "go" => {
                let text = app.text(None)?;
                let line = text.lines().nth(context["line"].as_u64().unwrap_or(1).saturating_sub(1) as usize).unwrap_or_default();
                let at = line.char_indices().nth(context["column"].as_u64().unwrap_or(1).saturating_sub(1) as usize).map_or(line.len(), |c| c.0);
                let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
                let from = line[..at].rfind(|c| !word(c)).map_or(0, |i| i + 1);
                let to = line[at..].find(|c| !word(c)).map_or(line.len(), |i| at + i);
                let key = line[from..to].to_string();
                let (_, all) = self.variables(app)?;
                let variable = all.get(&key).ok_or_else(|| anyhow!("{} is not an environment variable of this project", if key.is_empty() { "This" } else { &key }))?;
                // From code to the file, from the file to the code.
                let mut places: Vec<(String, usize)> = variable.set.iter().map(|s| (s.0.clone(), s.1)).collect();
                if context["path"].as_str().is_some_and(is_env) || places.is_empty() {
                    places = variable.used.clone();
                }
                let place = match places.len() {
                    0 => return Err(anyhow!("no code here asks for {key}")),
                    1 => 0,
                    _ => match app.pick(&key, &places.iter().map(|p| (p.0.clone(), format!("line {}", p.1))).collect::<Vec<_>>())? { Some(i) => i, None => return Ok(()) },
                };
                app.open(&places[place].0, Some(places[place].1))
            }
            "example" => {
                let files = Self::files(app)?;
                let real: Vec<&String> = files.iter().filter(|f| !is_example(f)).collect();
                let source = match real.len() {
                    0 => return Err(anyhow!("there is no .env file in this project")),
                    1 => 0,
                    _ => match app.pick("Write the example from", &real.iter().map(|f| (f.to_string(), String::new())).collect::<Vec<_>>())? { Some(i) => i, None => return Ok(()) },
                };
                let folder = real[source].rsplit_once('/').map_or(String::new(), |f| format!("{}/", f.0));
                let target = format!("{folder}.env.example");
                let full = app.root.clone().unwrap_or_default().join(&target);
                let old = std::fs::read_to_string(&full).unwrap_or_default();
                let have = read(&old);
                let source = app.text(Some(real[source]))?;
                let missing: Vec<String> = read(&source).entries.into_iter().map(|e| e.key).filter(|k| !have.entries.iter().any(|e| e.key == *k)).collect();
                if missing.is_empty() {
                    app.say("The example has every variable already");
                    return Ok(());
                }
                let glue = if old.is_empty() || old.ends_with('\n') { "" } else { "\n" };
                std::fs::write(&full, format!("{old}{glue}{}", missing.iter().map(|k| format!("{k}=\n")).collect::<String>()))?;
                app.open(&target, None)?;
                app.say(format!("Added {} without values", count(missing.len(), "name")));
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn panel(&mut self, app: &mut App, _: &str) -> Result<Value> {
        let (files, all) = self.variables(app)?;
        let mut out = vec![ui::check("Show values", self.show_values, "values")];
        let missing: Vec<_> = all.iter().filter(|(k, v)| v.set.is_empty() && !KNOWN.contains(&k.as_str())).collect();
        if !missing.is_empty() {
            out.push(ui::heading("Used in code, set nowhere"));
            out.extend(missing.iter().map(|(k, v)| ui::tone(ui::row(k.to_string(), format!("{}:{}", v.used[0].0, v.used[0].1), "warning", "open", json!([v.used[0].0, v.used[0].1])), "waiting")));
        }
        for file in &files {
            out.push(ui::heading(file.clone()));
            let mut any = false;
            for (key, v) in &all {
                for (_, line, value) in v.set.iter().filter(|s| s.0 == *file) {
                    any = true;
                    let first = value.lines().next().unwrap_or_default();
                    let shown: String = if self.show_values { first.chars().take(60).collect() } else if value.is_empty() { "empty".into() } else { "••••".into() };
                    let used = if v.used.is_empty() && !is_example(file) { "  not used".to_string() } else { String::new() };
                    out.push(ui::tools(ui::row(key.clone(), format!("{shown}{used}"), "key", "open", json!([file, line])), &[("search", "Where code asks for it", "uses")]));
                }
            }
            if !any {
                out.push(ui::muted("Nothing is set here."));
            }
        }
        if files.is_empty() {
            out.push(ui::muted("There is no .env file in this project."));
        }
        Ok(ui::column(out))
    }

    fn action(&mut self, app: &mut App, name: &str, value: &Value) -> Result<()> {
        match name {
            "values" => {
                self.show_values = !self.show_values;
                app.show(self, "variables")
            }
            "open" => app.open(value[0].as_str().unwrap_or_default(), value[1].as_u64().map(|l| l as usize)),
            "uses" => {
                let text = app.text(value[0].as_str())?;
                let line = value[1].as_u64().unwrap_or(0) as usize;
                let Some(entry) = read(&text).entries.into_iter().find(|e| e.line == line) else { return Ok(()) };
                let (_, all) = self.variables(app)?;
                let used = &all[&entry.key].used;
                if used.is_empty() {
                    app.say(format!("No code here asks for {}", entry.key));
                    return Ok(());
                }
                let shown: Vec<_> = used.iter().map(|u| (u.0.clone(), format!("line {}", u.1))).collect();
                match app.pick(&entry.key, &shown)? { Some(i) => app.open(&used[i].0, Some(used[i].1)), None => Ok(()) }
            }
            _ => Ok(()),
        }
    }

    fn complete(&mut self, app: &mut App, context: &Value) -> Result<Vec<Value>> {
        static END: OnceLock<Regex> = OnceLock::new();
        let end = END.get_or_init(|| Regex::new(&format!(r"(?:{ASKS}|\$\{{)[A-Za-z0-9_]*$")).unwrap());
        if !end.is_match(context["before"].as_str().unwrap_or_default()) {
            return Ok(Vec::new());
        }
        self.variables(app)?;
        Ok(self.known.iter().map(|(key, place)| json!({ "label": key, "detail": place })).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_libraries_read() {
        let file = read("# top\nexport A=1 # one\nB=\"two\\nlines\" # x\nC='it # is'\nKEY=\"-----BEGIN\nabc\n-----END\"\nA=2\nbad line\nD =3\n1X=2\nE=\"open\nF=5\n");
        let got: Vec<_> = file.entries.iter().map(|e| (e.key.as_str(), e.value.as_str(), e.line)).collect();
        assert_eq!(got, [("A", "1", 2), ("B", "two\nlines", 3), ("C", "it # is", 4), ("KEY", "-----BEGIN\nabc\n-----END", 5), ("A", "2", 8), ("D", "3", 10), ("E", "open", 12), ("F", "5", 13)]);
        assert_eq!(file.problems.iter().map(|p| p.0).collect::<Vec<_>>(), [8, 9, 10, 11, 12]);
        assert_eq!(file.comments[1], (2, 11..16));
    }

    #[test]
    fn sees_every_way_to_ask() {
        for code in ["os.Getenv(\"X1\")", "process.env.X1", "process.env['X1']", "import.meta.env.X1", "os.environ[\"X1\"]", "os.environ.get('X1', 2)", "ENV.fetch('X1')", "std::env::var(\"X1\")", "env!(\"X1\")", "System.getenv(\"X1\")", "Environment.GetEnvironmentVariable(\"X1\")", "Deno.env.get(\"X1\")"] {
            assert_eq!(&asks().captures(code).expect(code)[1], "X1");
        }
        assert!(is_env("a/.env.local") && is_env("prod.env") && !is_env("a/env.go") && is_example(".env.example"));
    }
}
