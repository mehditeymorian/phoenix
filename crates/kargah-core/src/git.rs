//! Git through the `git` program the user already has, so hooks, credentials and signing keep working.
use anyhow::{Context, Result, bail};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
    Conflicted,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub path: String,
    pub kind: ChangeKind,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub branch: String,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub changes: Vec<Change>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Commit {
    pub hash: String,
    pub author: String,
    pub when: String,
    pub subject: String,
    pub refs: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BlameLine {
    pub hash: String,
    pub author: String,
    pub when: String,
    pub subject: String,
}

/// A run of changed lines: `old` in the committed text, `new` in the current one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub old: Range<u32>,
    pub new: Range<u32>,
}

#[derive(Clone)]
pub struct Repo {
    pub root: PathBuf,
}

impl Repo {
    pub fn find(path: &Path) -> Option<Self> {
        let output = Command::new("git").arg("-C").arg(path).args(["rev-parse", "--show-toplevel"]).output().ok()?;
        let text = String::from_utf8(output.stdout).ok()?;
        (output.status.success() && !text.trim().is_empty()).then(|| Self { root: PathBuf::from(text.trim()) })
    }

    fn run(&self, args: &[&str]) -> Result<Vec<u8>> {
        let output = Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(["-c", "core.quotepath=false"])
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("PATH", crate::paths::child_path())
            .output()
            .context("git is not installed")?;
        if !output.status.success() {
            let message = String::from_utf8_lossy(&output.stderr);
            bail!("{}", message.trim().trim_start_matches("fatal: ").trim_start_matches("error: "));
        }
        Ok(output.stdout)
    }

    fn text(&self, args: &[&str]) -> Result<String> {
        Ok(String::from_utf8_lossy(&self.run(args)?).into_owned())
    }

    pub fn status(&self) -> Result<Status> {
        let output = self.text(&["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all"])?;
        let mut status = Status::default();
        let mut fields = output.split('\0');
        while let Some(line) = fields.next() {
            let mut parts = line.splitn(2, ' ');
            match (parts.next(), parts.next()) {
                (Some("#"), Some(rest)) => {
                    if let Some(name) = rest.strip_prefix("branch.head ") {
                        status.branch = name.to_string();
                    } else if let Some(name) = rest.strip_prefix("branch.upstream ") {
                        status.upstream = Some(name.to_string());
                    } else if let Some(counts) = rest.strip_prefix("branch.ab ") {
                        let mut counts = counts.split(' ').map(|n| n.trim_start_matches(['+', '-']).parse().unwrap_or(0));
                        status.ahead = counts.next().unwrap_or(0);
                        status.behind = counts.next().unwrap_or(0);
                    }
                }
                (Some(tag @ ("1" | "2" | "u")), Some(rest)) => {
                    let skip = match tag {
                        "1" => 7,
                        "2" => 8,
                        _ => 9,
                    };
                    let code = rest.get(..2).unwrap_or("..");
                    let path = rest.splitn(skip + 1, ' ').last().unwrap_or_default().to_string();
                    if tag == "2" {
                        fields.next();
                    }
                    let kind = match (tag, code) {
                        ("u", _) => ChangeKind::Conflicted,
                        ("2", _) => ChangeKind::Renamed,
                        (_, code) if code.contains('D') => ChangeKind::Deleted,
                        (_, code) if code.starts_with('A') => ChangeKind::Added,
                        _ => ChangeKind::Modified,
                    };
                    status.changes.push(Change { path, kind });
                }
                (Some("?"), Some(path)) => {
                    status.changes.push(Change { path: path.to_string(), kind: ChangeKind::Untracked })
                }
                _ => {}
            }
        }
        status.changes.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(status)
    }

    fn relative(&self, path: &Path) -> Option<String> {
        Some(path.strip_prefix(&self.root).ok()?.to_str()?.to_string())
    }

    /// The committed text of a file, or None when it is new.
    pub fn head_text(&self, path: &Path) -> Option<String> {
        let relative = self.relative(path)?;
        String::from_utf8(self.run(&["show", &format!("HEAD:{relative}")]).ok()?).ok()
    }

    pub fn text_at(&self, revision: &str, path: &str) -> Option<String> {
        String::from_utf8(self.run(&["show", &format!("{revision}:{path}")]).ok()?).ok()
    }

    /// Commits exactly these files, whatever else is staged.
    pub fn commit(&self, paths: &[String], message: &str, amend: bool) -> Result<String> {
        if message.trim().is_empty() && !amend {
            bail!("Write a commit message first");
        }
        let mut add = vec!["add", "-A", "--"];
        add.extend(paths.iter().map(String::as_str));
        if !paths.is_empty() {
            self.run(&add)?;
        }
        let mut args = vec!["commit", "-m", message];
        if amend {
            args.push("--amend");
        }
        args.push("--only");
        args.push("--");
        args.extend(paths.iter().map(String::as_str));
        self.run(&args)?;
        Ok(self.text(&["rev-parse", "--short", "HEAD"])?.trim().to_string())
    }

    /// Puts files back to their committed state. Untracked files are deleted, so callers confirm first.
    pub fn rollback(&self, changes: &[Change]) -> Result<()> {
        for change in changes {
            match change.kind {
                ChangeKind::Untracked => std::fs::remove_file(self.root.join(&change.path))?,
                ChangeKind::Added => {
                    self.run(&["rm", "--cached", "-q", "--", &change.path])?;
                }
                _ => {
                    self.run(&["checkout", "HEAD", "--", &change.path])?;
                }
            }
        }
        Ok(())
    }

    /// Remembers the working tree without touching it, so later changes can be reviewed or undone.
    pub fn snapshot(&self) -> Result<String> {
        let hash = self.text(&["stash", "create"])?.trim().to_string();
        Ok(if hash.is_empty() { self.text(&["rev-parse", "HEAD"])?.trim().to_string() } else { hash })
    }

    /// Tracked files that differ from a snapshot.
    pub fn changed_since(&self, revision: &str) -> Result<Vec<String>> {
        Ok(self.text(&["diff", "--name-only", "-z", revision])?.split('\0').filter(|p| !p.is_empty()).map(str::to_string).collect())
    }

    pub fn log(&self, limit: usize, path: Option<&str>) -> Result<Vec<Commit>> {
        let limit = format!("-n{limit}");
        let mut args = vec!["log", &limit, "--date=format:%d %b %Y %H:%M", "--pretty=format:%H%x1f%an%x1f%ad%x1f%s%x1f%D%x1e"];
        if let Some(path) = path {
            args.extend(["--follow", "--", path]);
        }
        let output = self.text(&args)?;
        Ok(output
            .split('\x1e')
            .filter_map(|record| {
                let mut fields = record.trim_start().split('\x1f').map(str::to_string);
                Some(Commit { hash: fields.next().filter(|h| !h.is_empty())?, author: fields.next()?, when: fields.next()?, subject: fields.next()?, refs: fields.next()? })
            })
            .collect())
    }

    pub fn commit_changes(&self, hash: &str) -> Result<Vec<Change>> {
        let output = self.text(&["show", "--first-parent", "--name-status", "--no-renames", "--format=", "-z", hash])?;
        let mut fields = output.split('\0').filter(|f| !f.is_empty());
        let mut changes = Vec::new();
        while let (Some(code), Some(path)) = (fields.next(), fields.next()) {
            let kind = match code {
                "A" => ChangeKind::Added,
                "D" => ChangeKind::Deleted,
                _ => ChangeKind::Modified,
            };
            changes.push(Change { path: path.to_string(), kind });
        }
        Ok(changes)
    }

    pub fn branches(&self) -> Result<Vec<(String, bool)>> {
        let output = self.text(&["for-each-ref", "--sort=-committerdate", "--format=%(HEAD)%(refname:short)", "refs/heads", "refs/remotes"])?;
        Ok(output
            .lines()
            .filter(|l| !l.ends_with("/HEAD") && l.len() > 1)
            .map(|line| (line[1..].to_string(), line.starts_with('*')))
            .collect())
    }

    pub fn checkout(&self, branch: &str) -> Result<()> {
        // A remote branch checks out as its local tracking branch.
        let local = branch.strip_prefix("origin/").unwrap_or(branch);
        self.run(&["switch", local]).map(|_| ())
    }

    pub fn create_branch(&self, name: &str) -> Result<()> {
        self.run(&["switch", "-c", name]).map(|_| ())
    }

    pub fn pull(&self) -> Result<()> {
        self.run(&["pull", "--ff-only"]).map(|_| ())
    }

    pub fn push(&self) -> Result<()> {
        if self.status()?.upstream.is_none() {
            return self.run(&["push", "-u", "origin", "HEAD"]).map(|_| ());
        }
        self.run(&["push"]).map(|_| ())
    }

    pub fn blame(&self, path: &Path) -> Result<Vec<BlameLine>> {
        let relative = self.relative(path).context("outside the repository")?;
        let output = self.text(&["blame", "--line-porcelain", "--", &relative])?;
        let mut lines = Vec::new();
        let mut current = BlameLine { hash: String::new(), author: String::new(), when: String::new(), subject: String::new() };
        for line in output.lines() {
            if line.starts_with('\t') {
                lines.push(current.clone());
            } else if let Some(author) = line.strip_prefix("author ") {
                current.author = author.to_string();
            } else if let Some(time) = line.strip_prefix("author-time ") {
                current.when = ago(time.parse().unwrap_or(0));
            } else if let Some(subject) = line.strip_prefix("summary ") {
                current.subject = subject.to_string();
            } else if line.split(' ').next().is_some_and(|h| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit())) {
                current.hash = line[..40].to_string();
            }
        }
        Ok(lines)
    }
}

fn ago(seconds: u64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let days = now.saturating_sub(seconds) / 86400;
    let plural = |n: u64, unit: &str| if n == 1 { format!("1 {unit} ago") } else { format!("{n} {unit}s ago") };
    match days {
        0 => "today".into(),
        1 => "yesterday".into(),
        2..=30 => plural(days, "day"),
        31..=364 => plural(days / 30, "month"),
        _ => plural(days / 365, "year"),
    }
}

/// Line-level differences between two texts.
pub fn diff(old: &str, new: &str) -> Vec<Hunk> {
    use imara_diff::{Algorithm, Diff, InternedInput};
    let input = InternedInput::new(old, new);
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    diff.postprocess_lines(&input);
    diff.hunks().map(|h| Hunk { old: h.before, new: h.after }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_changed_lines() {
        let hunks = diff("a\nb\nc\n", "a\nx\nc\nd\n");
        assert_eq!(hunks, vec![Hunk { old: 1..2, new: 1..2 }, Hunk { old: 3..3, new: 3..4 }]);
        assert!(diff("same\n", "same\n").is_empty());
    }
}
