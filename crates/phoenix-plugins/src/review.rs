//! Review: everything that changed since you last looked, whoever changed it, committed or not.
//!
//! What "looked" means is a tree of the whole project in Git's own format, made with an index and an object folder
//! of our own. The repository, its index and its stashes are never touched.
use crate::kit::{App, Plugin, ago, count, seconds_now, ui};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Default)]
pub struct Review {
    changes: Vec<Change>,
    commits: Vec<String>,
    now: String,
    busy: bool,
    again: bool,
    error: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub path: String,
    pub kind: char,
    pub added: usize,
    pub removed: usize,
    pub at: u64,
}

/// Git over a store beside the repository.
struct Store {
    root: PathBuf,
    home: PathBuf,
    objects: PathBuf,
}

impl Store {
    fn open(root: &Path) -> Result<Self> {
        let ask = |what: &str| -> Result<PathBuf> {
            let out = Command::new("git").arg("-C").arg(root).args(["rev-parse", "--path-format=absolute", what]).output().context("git is not installed")?;
            if !out.status.success() { bail!("This project has no Git repository yet. Review needs one.") }
            Ok(PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
        };
        let (top, common) = (ask("--show-toplevel")?, ask("--git-common-dir")?);
        let key = top.to_string_lossy().bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
        let home = std::env::current_dir()?.join("review").join(format!("{key:x}"));
        std::fs::create_dir_all(home.join("objects"))?;
        let index = home.join("index");
        if !index.exists() {
            // Starting from the repository's own index spares reading files that did not change.
            let _ = std::fs::copy(ask("--absolute-git-dir")?.join("index"), &index);
        }
        Ok(Self { root: top, home, objects: common.join("objects") })
    }

    fn git(&self, index: &str, args: &[&str]) -> Result<Vec<u8>> {
        let out = Command::new("git")
            .arg("-C").arg(&self.root)
            // Large files kept elsewhere stay pointers, and nobody's filters run.
            .args(["-c", "filter.lfs.clean=cat", "-c", "filter.lfs.process=", "-c", "filter.lfs.required=false", "-c", "core.fsmonitor=false", "-c", "core.safecrlf=false", "-c", "core.quotepath=false"])
            .args(args)
            .env("GIT_INDEX_FILE", self.home.join(index))
            .env("GIT_OBJECT_DIRECTORY", self.home.join("objects"))
            .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &self.objects)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .output()?;
        if !out.status.success() { bail!("{}", String::from_utf8_lossy(&out.stderr).trim().lines().last().unwrap_or("git failed")) }
        Ok(out.stdout)
    }

    fn text(&self, index: &str, args: &[&str]) -> Result<String> {
        Ok(String::from_utf8_lossy(&self.git(index, args)?).into_owned())
    }

    /// The project as it is on disk, as a tree.
    fn now(&self) -> Result<String> {
        self.git("index", &["add", "-A", "--", "."])?;
        Ok(self.text("index", &["write-tree"])?.trim().to_string())
    }

    fn head(&self) -> String {
        self.text("index", &["rev-parse", "HEAD"]).unwrap_or_default().trim().to_string()
    }

    /// The tree last seen, the commit then, and when. At first that is the last commit, so open work shows.
    fn seen(&self) -> (String, String, u64) {
        let text = std::fs::read_to_string(self.home.join("seen")).unwrap_or_default();
        let mut parts = text.split_whitespace();
        match (parts.next(), parts.next(), parts.next().and_then(|t| t.parse().ok())) {
            (Some(tree), Some(head), Some(at)) => (tree.into(), if head == "-" { String::new() } else { head.into() }, at),
            _ => {
                let empty = "4b825dc642cb6eb9a060e54bf8d69288fbee4904".to_string();
                (self.text("index", &["rev-parse", "HEAD^{tree}"]).map_or(empty, |t| t.trim().to_string()), self.head(), 0)
            }
        }
    }

    fn see(&self, tree: &str, head: &str, at: u64) -> Result<()> {
        Ok(std::fs::write(self.home.join("seen"), format!("{tree} {} {at}", if head.is_empty() { "-" } else { head }))?)
    }

    /// Marks one file as seen and leaves the others.
    fn see_one(&self, path: &str, now: &str) -> Result<()> {
        let (seen, head, at) = self.seen();
        self.git("one", &["read-tree", &seen])?;
        let entry = self.text("one", &["ls-tree", "-r", now, "--", &format!(":(literal){path}")])?;
        match entry.split_once('\t').map(|e| e.0.split_whitespace().collect::<Vec<_>>()) {
            Some(parts) if parts.len() == 3 => self.git("one", &["update-index", "--add", "--cacheinfo", &format!("{},{},{path}", parts[0], parts[2])])?,
            _ => self.git("one", &["update-index", "--force-remove", "--", path])?,
        };
        let tree = self.text("one", &["write-tree"])?;
        self.see(tree.trim(), &head, at.max(1))
    }

    fn changes(&self, seen: &str, now: &str) -> Result<Vec<Change>> {
        let kinds = self.text("index", &["diff-tree", "-r", "--no-renames", "--name-status", "-z", seen, now])?;
        let numbers = self.text("index", &["diff-tree", "-r", "--no-renames", "--numstat", "-z", seen, now])?;
        let mut all = changes(&kinds, &numbers);
        for change in &mut all {
            change.at = std::fs::metadata(self.root.join(&change.path)).ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
        }
        all.sort_by(|a, b| b.at.cmp(&a.at).then(a.path.cmp(&b.path)));
        Ok(all)
    }
}

/// Puts together what `--name-status -z` and `--numstat -z` say.
pub fn changes(kinds: &str, numbers: &str) -> Vec<Change> {
    let mut lines = std::collections::HashMap::new();
    for entry in numbers.split('\0') {
        let mut parts = entry.splitn(3, '\t');
        if let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next()) {
            lines.insert(path, (added.parse().unwrap_or(0), removed.parse().unwrap_or(0)));
        }
    }
    let mut fields = kinds.split('\0').filter(|f| !f.is_empty());
    let mut out = Vec::new();
    while let (Some(kind), Some(path)) = (fields.next(), fields.next()) {
        let (added, removed) = lines.get(path).copied().unwrap_or_default();
        out.push(Change { path: path.into(), kind: kind.chars().next().unwrap_or('M'), added, removed, at: 0 });
    }
    out
}

impl Review {
    /// Looks again beside the loop: the first look at a large project takes a moment.
    fn look(&mut self, app: &App) -> Result<()> {
        if self.busy {
            self.again = true;
            return Ok(());
        }
        let root = app.root()?;
        self.busy = true;
        app.work(move || {
            let look = || -> Result<Value> {
                let store = Store::open(&root)?;
                let now = store.now()?;
                let (seen, head, at) = store.seen();
                let changes: Vec<Value> = store.changes(&seen, &now)?.into_iter().map(|c| json!([c.path, c.kind.to_string(), c.added, c.removed, c.at])).collect();
                let commits = if head.is_empty() || at == 0 { String::new() } else { store.text("index", &["log", "--format=%h %s", "-n", "30", &format!("{head}..HEAD")]).unwrap_or_default() };
                Ok(json!({ "now": now, "changes": changes, "commits": commits.lines().collect::<Vec<_>>() }))
            };
            look().unwrap_or_else(|e| json!({ "error": format!("{e:#}") }))
        });
        Ok(())
    }
}

impl Plugin for Review {
    fn panel(&mut self, app: &mut App, _: &str) -> Result<Value> {
        if self.now.is_empty() && self.error.is_empty() {
            self.look(app)?;
            return Ok(ui::muted("Comparing with the last time you looked…"));
        }
        if !self.error.is_empty() {
            return Ok(ui::muted(self.error.clone()));
        }
        let at = Store::open(&app.root()?)?.seen().2;
        let since = if at < 2 { "the last commit".to_string() } else { format!("you looked, {}", ago(at)) };
        if self.changes.is_empty() {
            return Ok(ui::column(vec![ui::muted(format!("Nothing changed since {since}.")), ui::muted("Leave this open while an agent works, and its files appear here.")]));
        }
        let (added, removed) = self.changes.iter().fold((0, 0), |s, c| (s.0 + c.added, s.1 + c.removed));
        let mut rows = vec![
            ui::heading(format!("{} changed since {since}", count(self.changes.len(), "file"))),
            ui::muted(format!("+{added} −{removed}")),
            ui::bar(vec![ui::primary("Mark all as seen", "seen", Value::Null), ui::button("Next change", "next", Value::Null)]),
        ];
        for c in self.changes.iter().take(400) {
            let what = match c.kind { 'A' => "new".to_string(), 'D' => "deleted".into(), _ => format!("+{} −{}", c.added, c.removed) };
            let when = if c.at > 0 { format!("{what} · {}", ago(c.at)) } else { what };
            let row = ui::row(&c.path, when, match c.kind { 'A' => "plus", 'D' => "minus", _ => "file" }, "diff", json!(c.path));
            rows.push(ui::tools(ui::tone(row, match c.kind { 'A' => "good", 'D' => "bad", _ => "" }), &[("view", "Open the file", "open"), ("check", "Seen", "one")]));
        }
        if self.changes.len() > 400 {
            rows.push(ui::muted(format!("and {} more", self.changes.len() - 400)));
        }
        if !self.commits.is_empty() {
            rows.push(ui::heading(format!("{} since then", count(self.commits.len(), "commit"))));
            rows.extend(self.commits.iter().map(|c| { let (hash, title) = c.split_once(' ').unwrap_or((c, "")); ui::row(title, hash, "commit", "", Value::Null) }));
        }
        Ok(ui::column(rows))
    }

    fn event(&mut self, app: &mut App, _: &str, _: &str) -> Result<()> {
        self.look(app)
    }

    fn command(&mut self, app: &mut App, id: &str, _: &Value) -> Result<()> {
        match id {
            "seen" => self.action(app, "seen", &Value::Null),
            _ => { app.reveal("review"); self.look(app) }
        }
    }

    fn action(&mut self, app: &mut App, name: &str, value: &Value) -> Result<()> {
        let store = Store::open(&app.root()?)?;
        let path = value.as_str().unwrap_or_default().to_string();
        let shown = |p: &str| store.root.join(p).to_string_lossy().to_string();
        match name {
            "seen" => {
                let now = if self.now.is_empty() { store.now()? } else { self.now.clone() };
                store.see(&now, &store.head(), seconds_now())?;
            }
            "one" => store.see_one(&path, &self.now)?,
            "open" => return app.open(&shown(&path), None),
            "diff" | "next" => {
                let path = if name == "next" { match self.changes.first() { Some(c) => c.path.clone(), None => return Ok(()) } } else { path };
                let kind = self.changes.iter().find(|c| c.path == path).map_or('M', |c| c.kind);
                let old = store.text("index", &["cat-file", "blob", &format!("{}:{path}", store.seen().0)]).unwrap_or_default();
                app.diff(&format!("{path} since you looked"), &shown(&path), &old, if kind == 'D' { Some("") } else { None })?;
                if name == "next" { store.see_one(&path, &self.now)? } else { return Ok(()) }
            }
            _ => return Ok(()),
        }
        self.look(app)
    }

    fn done(&mut self, app: &mut App, answer: Value) -> Result<()> {
        self.busy = false;
        self.error = answer["error"].as_str().unwrap_or_default().to_string();
        if self.error.is_empty() {
            self.now = answer["now"].as_str().unwrap_or_default().into();
            self.changes = answer["changes"].as_array().into_iter().flatten().filter_map(|c| Some(Change { path: c[0].as_str()?.into(), kind: c[1].as_str()?.chars().next()?, added: c[2].as_u64()? as usize, removed: c[3].as_u64()? as usize, at: c[4].as_u64()? })).collect();
            self.commits = answer["commits"].as_array().into_iter().flatten().filter_map(|c| c.as_str().map(str::to_string)).collect();
        }
        app.status(&if self.changes.is_empty() { String::new() } else { format!("{} to review", self.changes.len()) });
        app.show(self, "review")?;
        if std::mem::take(&mut self.again) { self.look(app)? }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_files_through_commits_and_leaves_the_repository_alone() {
        let base = std::env::temp_dir().join(format!("phoenix-review-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("p");
        std::fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| { let o = Command::new("git").arg("-C").arg(&root).args(["-c", "user.name=a", "-c", "user.email=a@a"]).args(args).output().unwrap(); String::from_utf8_lossy(&o.stdout).to_string() };
        git(&["init", "-q"]);
        std::fs::write(root.join("a.txt"), "1\n2\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "one"]);
        let real = root.canonicalize().unwrap();
        let store = Store { home: base.join("s"), objects: real.join(".git/objects"), root: real };
        std::fs::create_dir_all(store.home.join("objects")).unwrap();
        std::fs::write(root.join("a.txt"), "1\n2\n3\n").unwrap();
        std::fs::write(root.join("b c.txt"), "new\n").unwrap();
        let (before, objects) = (git(&["status", "--porcelain"]), git(&["count-objects"]));
        let look = || { let now = store.now().unwrap(); (store.changes(&store.seen().0, &now).unwrap(), now) };
        let (found, now) = look();
        let mut names: Vec<_> = found.iter().map(|c| (c.path.as_str(), c.kind, c.added, c.removed)).collect();
        names.sort();
        assert_eq!(names, [("a.txt", 'M', 1, 0), ("b c.txt", 'A', 1, 0)]);
        assert_eq!((git(&["status", "--porcelain"]), git(&["count-objects"])), (before, objects), "the repository was touched");
        store.see_one("b c.txt", &now).unwrap();
        // Committing does not hide what was not looked at.
        git(&["add", "."]);
        git(&["commit", "-qm", "two"]);
        assert_eq!(look().0.iter().map(|c| c.path.clone()).collect::<Vec<_>>(), ["a.txt"]);
        std::fs::remove_file(root.join("b c.txt")).unwrap();
        let (found, now) = look();
        assert!(found.iter().any(|c| c.kind == 'D'));
        store.see_one("b c.txt", &now).unwrap();
        store.see(&now, "", 5).unwrap();
        assert!(look().0.is_empty());
        let _ = std::fs::remove_dir_all(base);
    }
}
