//! Project Overview: what a project is made of and where it moves, for someone who has not been there for a while.
use crate::kit::{App, Plugin, ago, count, output, thousands, ui};
use anyhow::Result;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;

#[derive(Default)]
pub struct Overview {
    data: Value,
    busy: bool,
}

const LANGUAGES: [(&str, &str); 44] = [
    ("go", "Go"), ("rs", "Rust"), ("py", "Python"), ("js", "JavaScript"), ("mjs", "JavaScript"), ("cjs", "JavaScript"), ("jsx", "JavaScript"), ("ts", "TypeScript"), ("tsx", "TypeScript"), ("java", "Java"), ("kt", "Kotlin"),
    ("swift", "Swift"), ("c", "C"), ("h", "C"), ("cc", "C++"), ("cpp", "C++"), ("hpp", "C++"), ("cs", "C#"), ("rb", "Ruby"), ("php", "PHP"), ("lua", "Lua"), ("zig", "Zig"), ("dart", "Dart"), ("scala", "Scala"), ("ex", "Elixir"), ("exs", "Elixir"),
    ("sh", "Shell"), ("bash", "Shell"), ("sql", "SQL"), ("proto", "Protobuf"), ("graphql", "GraphQL"), ("tf", "Terraform"), ("html", "HTML"), ("css", "CSS"), ("scss", "CSS"), ("vue", "Vue"), ("svelte", "Svelte"), ("yaml", "YAML"), ("yml", "YAML"),
    ("toml", "TOML"), ("json", "JSON"), ("md", "Markdown"), ("mdx", "Markdown"), ("xml", "XML"),
];

fn is_test(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.contains("_test.") || name.contains(".test.") || name.contains(".spec.") || name.starts_with("test_") || path.split('/').any(|p| ["test", "tests", "__tests__", "spec"].contains(&p))
}

fn is_own(path: &str) -> bool {
    !path.split('/').any(|p| ["node_modules", "vendor", "dist", "third_party"].contains(&p)) && !["package-lock.json", "pnpm-lock.yaml", ".lock", "go.sum"].iter().any(|n| path.ends_with(n)) && !path.contains(".min.")
}

/// Files that changed most, from `git log --name-only`: (path, commits).
pub fn busiest(log: &str) -> Vec<(String, usize)> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    log.lines().filter(|l| !l.is_empty() && is_own(l)).for_each(|l| *counts.entry(l).or_default() += 1);
    let mut all: Vec<(String, usize)> = counts.into_iter().map(|(p, n)| (p.to_string(), n)).collect();
    all.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    all
}

fn measure(root: &Path, files: &[String]) -> Value {
    let (mut languages, mut largest): (HashMap<&str, (u64, u64)>, Vec<(u64, &String)>) = Default::default();
    let (mut tests, mut code) = (0u64, 0u64);
    for file in files.iter().filter(|f| is_own(f)) {
        let ending = file.rsplit('/').next().and_then(|n| n.rsplit_once('.')).map_or(String::new(), |n| n.1.to_lowercase());
        let Some((_, language)) = LANGUAGES.iter().find(|l| l.0 == ending) else { continue };
        let Ok(bytes) = std::fs::read(root.join(file)) else { continue };
        let lines = bytes.iter().filter(|b| **b == b'\n').count() as u64;
        let own = languages.entry(language).or_default();
        *own = (own.0 + lines, own.1 + 1);
        if !["JSON", "Markdown", "YAML", "TOML", "XML"].contains(language) {
            largest.push((lines, file));
            code += lines;
            if is_test(file) { tests += lines }
        }
    }
    let mut languages: Vec<_> = languages.into_iter().collect();
    languages.sort_by_key(|l| std::cmp::Reverse(l.1.0));
    largest.sort_by_key(|l| std::cmp::Reverse(l.0));
    let git = |args: &[&str]| output(root, "git", args).unwrap_or_default();
    let log = git(&["log", "--since=90.days", "--name-only", "--relative", "--format=", "--no-merges", "-n", "3000"]);
    json!({
        "files": files.len(), "code": code, "tests": tests,
        "languages": languages.into_iter().take(9).map(|(l, (lines, n))| json!([l, lines, n])).collect::<Vec<_>>(),
        "largest": largest.into_iter().take(8).map(|(n, f)| json!([f, n])).collect::<Vec<_>>(),
        "busiest": busiest(&log).into_iter().take(10).collect::<Vec<_>>(),
        "people": git(&["shortlog", "-sn", "--no-merges", "--since=1.year", "HEAD"]).lines().take(6).map(|l| l.trim().replace('\t', "  ")).collect::<Vec<_>>(),
        "commits": git(&["log", "-n", "6", "--format=%h%x09%ct%x09%s"]).lines().collect::<Vec<_>>(),
        "branch": git(&["branch", "--show-current"]).trim(),
        "remote": git(&["remote", "get-url", "origin"]).trim(),
    })
}

impl Overview {
    fn look(&mut self, app: &mut App) -> Result<()> {
        if self.busy { return Ok(()) }
        let (root, files) = (app.root()?, app.files()?);
        self.busy = true;
        app.work(move || measure(&root, &files));
        Ok(())
    }
}

impl Plugin for Overview {
    fn panel(&mut self, app: &mut App, _: &str) -> Result<Value> {
        if self.data.is_null() {
            self.look(app)?;
            return Ok(ui::muted("Counting…"));
        }
        let (d, root) = (&self.data, app.root()?);
        let list = |key: &str| d[key].as_array().cloned().unwrap_or_default();
        let number = |v: &Value| thousands(v.as_u64().unwrap_or(0));
        let code = d["code"].as_u64().unwrap_or(0);
        let mut rows = vec![ui::heading(root.file_name().unwrap_or_default().to_string_lossy()), ui::muted({ let tests = d["tests"].as_u64().unwrap_or(0) * 100 / code.max(1); format!("{} files, {} lines of code{}", number(&d["files"]), thousands(code), if tests > 0 { format!(", {tests}% of them tests") } else { String::new() }) })];
        if let Some(readme) = ["README.md", "readme.md", "README"].iter().find(|r| root.join(r).is_file()) { rows.push(ui::row(*readme, "", "info", "open", json!([readme, 1]))) }
        rows.push(ui::heading("Made of"));
        let total: u64 = list("languages").iter().filter_map(|l| l[1].as_u64()).sum();
        for l in list("languages") {
            let share = l[1].as_u64().unwrap_or(0) as f64 / total.max(1) as f64;
            rows.push(ui::row(l[0].as_str().unwrap_or_default(), format!("{} lines · {} files", number(&l[1]), number(&l[2])), "", "", Value::Null));
            rows.push(json!({ "type": "progress", "share": share }));
        }
        if !list("busiest").is_empty() { rows.push(ui::heading("Changed most in 90 days")) }
        rows.extend(list("busiest").iter().map(|b| ui::row(b[0].as_str().unwrap_or_default(), count(b[1].as_u64().unwrap_or(0) as usize, "commit"), "history", "open", json!([b[0], 1]))));
        if !list("commits").is_empty() { rows.push(ui::heading("Latest commits")) }
        rows.extend(list("commits").iter().filter_map(|c| { let mut p = c.as_str()?.splitn(3, '\t'); let (hash, at, title) = (p.next()?, p.next()?, p.next()?); Some(ui::row(title, format!("{hash} · {}", ago(at.parse().ok()?)), "commit", "", Value::Null)) }));
        rows.push(ui::heading("Longest files"));
        rows.extend(list("largest").iter().map(|b| ui::row(b[0].as_str().unwrap_or_default(), format!("{} lines", number(&b[1])), "file", "open", json!([b[0], 1]))));
        if !list("people").is_empty() { rows.push(ui::heading("Commits in a year")) }
        rows.extend(list("people").iter().map(|p| ui::muted(p.as_str().unwrap_or_default())));
        rows.push(ui::bar(vec![ui::button("Count again", "again", Value::Null)]));
        Ok(ui::column(rows))
    }

    fn action(&mut self, app: &mut App, name: &str, value: &Value) -> Result<()> {
        match name { "open" => app.open(value[0].as_str().unwrap_or_default(), None), _ => self.look(app) }
    }

    fn command(&mut self, app: &mut App, _: &str, _: &Value) -> Result<()> {
        app.reveal("overview");
        self.look(app)
    }

    fn done(&mut self, app: &mut App, answer: Value) -> Result<()> {
        (self.busy, self.data) = (false, answer);
        app.show(self, "overview")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_what_moves() {
        assert_eq!(busiest("a.go\nb.go\n\na.go\nvendor/x.go\n"), [("a.go".to_string(), 2), ("b.go".to_string(), 1)]);
        assert!(is_test("a/b_test.go") && is_test("tests/x.py") && !is_test("latest.go"));
    }
}
