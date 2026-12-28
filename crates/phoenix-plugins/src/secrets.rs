//! Secret Scan: keys and passwords in code, before they are committed. Values never leave this process whole: windows,
//! messages and logs show only how they begin.
use crate::kit::{App, Plugin, count, output, ui};
use anyhow::Result;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;

#[derive(Default)]
pub struct Secrets {
    found: BTreeMap<String, Vec<Secret>>,
    all: bool,
    looked: usize,
    busy: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Secret {
    pub line: usize,
    pub what: String,
    pub shown: String,
}

/// Forms that belong to one service, so a match is nearly always a key.
static KNOWN: LazyLock<Vec<(&str, Regex)>> = LazyLock::new(|| {
    [
        ("A private key", r"-----BEGIN (?:[A-Z]+ )?PRIVATE KEY(?: BLOCK)?-----"),
        ("An AWS access key", r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b"),
        ("A GitHub token", r"\b(?:gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{60,})"),
        ("A GitLab token", r"\bglpat-[A-Za-z0-9_\-]{20,}"),
        ("A Slack token", r"\bxox[abposr]-[A-Za-z0-9\-]{10,}"),
        ("A Google API key", r"\bAIza[0-9A-Za-z_\-]{35}\b"),
        ("A Stripe key", r"\b[sr]k_live_[0-9A-Za-z]{20,}"),
        ("An Anthropic key", r"\bsk-ant-[A-Za-z0-9_\-]{24,}"),
        ("An OpenAI key", r"\bsk-(?:proj|svcacct|admin)-[A-Za-z0-9_\-]{24,}"),
        ("An npm token", r"\bnpm_[A-Za-z0-9]{36}\b"),
        ("A PyPI token", r"\bpypi-AgE[A-Za-z0-9_\-]{50,}"),
        ("A SendGrid key", r"\bSG\.[A-Za-z0-9_\-]{20,}\.[A-Za-z0-9_\-]{30,}"),
        ("A Telegram bot token", r"\b\d{8,10}:AA[A-Za-z0-9_\-]{33}\b"),
        ("A password in an address", r"\b[a-z][a-z0-9+]{2,}://[^\s:/@'\x22$<{]+:(?P<value>[^\s@/'\x22$<{]{4,})@[\w.\-]+"),
    ]
    .into_iter()
    .map(|(what, form)| (what, Regex::new(form).unwrap()))
    .collect()
});
/// A name that says secret, and a value in quotes.
static NAMED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)\b(?P<name>[\w\-]*(?:password|passwd|secret|api[_\-]?key|access[_\-]?token|auth[_\-]?token|private[_\-]?key)[\w\-]*)["']?\s*(?::=|=>|[:=])\s*["'`](?P<value>[^"'`\s]{8,})["'`]"#).unwrap());

/// Bits per character: words have about three, random keys more than four.
fn randomness(text: &str) -> f64 {
    let mut counts = std::collections::HashMap::new();
    text.chars().for_each(|c| *counts.entry(c).or_insert(0usize) += 1);
    let n = text.chars().count() as f64;
    counts.values().map(|c| *c as f64 / n).map(|p| -p * p.log2()).sum()
}

fn is_placeholder(value: &str) -> bool {
    let low = value.to_lowercase();
    ["example", "changeme", "change-me", "placeholder", "your", "xxxx", "****", "....", "dummy", "sample", "redacted", "insert", "todo", "test", "fake", "1234567", "abcdef", "password", "secret", "localhost"].iter().any(|w| low.contains(w))
        || value.contains("${") || value.contains("{{") || value.starts_with('$') || value.starts_with('<') || value.starts_with('%') || value.contains("()") || value.contains("process.env")
}

fn shown(value: &str) -> String {
    let start: String = value.chars().take(if value.chars().count() > 16 { 6 } else { 2 }).collect();
    format!("{start}…")
}

pub fn scan(text: &str) -> Vec<Secret> {
    let mut out: Vec<Secret> = Vec::new();
    for (i, line) in text.lines().enumerate().filter(|(_, l)| l.len() < 4000) {
        // A line that says so has been looked at by a person. The mark is the one gitleaks uses.
        if line.contains("gitleaks:allow") {
            continue;
        }
        let known = KNOWN.iter().find_map(|(what, form)| {
            let c = form.captures(line)?;
            let value = c.name("value").or(c.get(0))?.as_str();
            (!is_placeholder(value) || *what == "A private key").then(|| (what.to_string(), shown(value)))
        });
        let named = || {
            let c = NAMED.captures(line)?;
            let value = &c["value"];
            let mixed = value.chars().any(|c| c.is_ascii_digit()) && value.chars().any(|c| c.is_alphabetic());
            (mixed && randomness(value) > 3.2 && !is_placeholder(value) && !value.contains('/') ).then(|| (format!("{} looks like a real secret", &c["name"]), shown(value)))
        };
        if let Some((what, shown)) = known.or_else(named) {
            out.push(Secret { line: i + 1, what, shown });
        }
    }
    out
}

/// Files where such things are expected, or that nobody writes by hand.
fn is_skipped(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    [".lock", ".sum", ".svg", ".min.js", ".map", ".snap", ".example", ".sample", ".template", ".png", ".jpg", ".pdf", ".woff2"].iter().any(|e| name.ends_with(e))
        || ["package-lock.json", "pnpm-lock.yaml", "yarn.lock"].contains(&name)
        || path.split('/').any(|p| ["node_modules", "vendor", "testdata", "fixtures", "__fixtures__"].contains(&p))
}

/// Tracked files, or only what is not committed yet. Ignored files are where secrets belong.
fn files(root: &Path, all: bool) -> Result<Vec<String>> {
    let list = if all { output(root, "git", &["ls-files", "-z", "--cached", "--others", "--exclude-standard"])? } else {
        output(root, "git", &["diff", "--name-only", "--relative", "-z", "HEAD"]).unwrap_or_default() + &output(root, "git", &["ls-files", "-z", "--others", "--exclude-standard"])?
    };
    Ok(list.split('\0').filter(|f| !f.is_empty() && !is_skipped(f)).map(str::to_string).collect())
}

impl Secrets {
    fn look(&mut self, app: &App) -> Result<()> {
        if self.busy { return Ok(()) }
        let (root, all) = (app.root()?, self.all);
        self.busy = true;
        app.work(move || {
            let files = match files(&root, all) { Ok(files) => files, Err(e) => return json!({ "error": e.to_string() }) };
            let mut found = serde_json::Map::new();
            for file in &files {
                let path = root.join(file);
                if std::fs::metadata(&path).is_ok_and(|m| m.len() < 1 << 20) && let Ok(text) = std::fs::read_to_string(&path) {
                    let hits = scan(&text);
                    if !hits.is_empty() { found.insert(file.clone(), hits.into_iter().map(|h| json!([h.line, h.what, h.shown])).collect()); }
                }
            }
            json!({ "looked": files.len(), "found": found })
        });
        Ok(())
    }
}

impl Plugin for Secrets {
    fn panel(&mut self, app: &mut App, _: &str) -> Result<Value> {
        if self.looked == 0 { self.look(app)? }
        let total: usize = self.found.values().map(Vec::len).sum();
        let mut rows = vec![ui::bar(vec![ui::button(if self.all { "Only changes" } else { "Scan the whole project" }, "scope", Value::Null)])];
        rows.push(ui::muted(match (self.busy, total) {
            (true, _) => "Looking…".to_string(),
            (_, 0) => format!("No keys or passwords in {}.", if self.all { count(self.looked, "file") } else { format!("{} not committed yet", count(self.looked, "file")) }),
            _ => format!("{} in {}. If one was ever pushed, replace it at the service: deleting the line is not enough.", count(total, "secret"), count(self.found.len(), "file")),
        }));
        for (file, hits) in &self.found {
            rows.extend(hits.iter().map(|h| ui::tone(ui::row(format!("{}: {}", h.what, h.shown), format!("{file}:{}", h.line), "key", "open", json!([file, h.line])), "bad")));
        }
        Ok(ui::column(rows))
    }

    fn action(&mut self, app: &mut App, name: &str, value: &Value) -> Result<()> {
        if name == "open" {
            return app.open(value[0].as_str().unwrap_or_default(), value[1].as_u64().map(|l| l as usize));
        }
        self.all = !self.all;
        self.look(app)?;
        app.show(self, "secrets")
    }

    fn event(&mut self, app: &mut App, name: &str, _: &str) -> Result<()> {
        // The whole project is read again only when asked.
        if (name == "files" || name == "saved") && !self.all { self.look(app)? }
        Ok(())
    }

    fn command(&mut self, app: &mut App, _: &str, _: &Value) -> Result<()> {
        self.all = true;
        app.reveal("secrets");
        self.look(app)
    }

    fn done(&mut self, app: &mut App, answer: Value) -> Result<()> {
        self.busy = false;
        if let Some(error) = answer["error"].as_str() { app.fail(error) }
        let before = std::mem::take(&mut self.found);
        self.looked = answer["looked"].as_u64().unwrap_or(0) as usize;
        for (file, hits) in answer["found"].as_object().into_iter().flatten() {
            self.found.insert(file.clone(), hits.as_array().into_iter().flatten().filter_map(|h| Some(Secret { line: h[0].as_u64()? as usize, what: h[1].as_str()?.into(), shown: h[2].as_str()?.into() })).collect());
        }
        for file in before.keys().filter(|f| !self.found.contains_key(*f)) { app.problems(file, Vec::new()) }
        for (file, hits) in self.found.iter().filter(|(f, h)| before.get(*f) != Some(h)) {
            app.problems(file, hits.iter().map(|h| (h.line, format!("{} ({}). Keep it out of Git.", h.what, h.shown), "warning")).collect());
        }
        app.status(&if self.found.is_empty() { String::new() } else { count(self.found.values().map(Vec::len).sum(), "secret") });
        app.show(self, "secrets")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_keys_and_shows_little_of_them() {
        // Put together here, so that this file is not a finding itself.
        let aws = ["AKIA", "Q3EGRS7ZTB4WLN2P"].concat();
        let text = format!("a\nid = {aws}\npassword = \"{}\"\nurl = postgres://me:{}@db.host/x\n", "k9Xv2!mQ8zLp", "n0tInGit77");
        let found = scan(&text);
        assert_eq!(found.iter().map(|f| f.line).collect::<Vec<_>>(), [2, 3, 4]);
        assert_eq!(found[0].shown, "AKIAQ3…");
        assert!(found.iter().all(|f| !f.shown.contains("GRS7") && f.shown.chars().count() < 8));
        for fine in ["password = \"changeme123\"", "api_key: \"${API_KEY}\"", "secret = os.environ['X']", "postgres://user:password@localhost/x", "token_url = \"https://a.b/oauth2/token1\"", "passwordField = \"loginPassword1\""] {
            assert!(scan(fine).is_empty(), "{fine}");
        }
        assert!(is_skipped("a/testdata/key.pem") && !is_skipped("src/a.go"));
    }
}
