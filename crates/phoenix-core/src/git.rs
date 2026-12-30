//! Git through the `git` program the user already has, so hooks, credentials and signing keep working.
use crate::progress::{self, Progress};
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
    /// A merge, rebase, cherry-pick or revert waiting to be finished.
    pub operation: Option<crate::vcs::Operation>,
    /// Files that collided, including the ones already resolved in this operation.
    pub conflicts: Vec<crate::vcs::Conflict>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Commit {
    pub hash: String,
    pub parents: Vec<String>,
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
    /// The git folder, which for a worktree is not `.git`.
    pub dir: PathBuf,
    /// Told how far the commands are.
    progress: Option<Progress>,
}

impl Repo {
    pub fn find(path: &Path) -> Option<Self> {
        let output = Command::new("git").arg("-C").arg(path).args(["rev-parse", "--show-toplevel", "--absolute-git-dir"]).output().ok()?;
        let text = String::from_utf8(output.stdout).ok()?;
        let mut lines = text.lines().map(PathBuf::from);
        output.status.success().then(|| Some(Self { root: lines.next()?, dir: lines.next()?, progress: None }))?
    }

    /// The same repository, whose commands say how far they are.
    pub fn with(self, progress: Progress) -> Self {
        Self { progress: Some(progress), ..self }
    }

    /// Asking for a password has nowhere to show, so it fails instead of waiting for ever.
    pub fn clone_from(address: &str, to: &Path, progress: &Progress) -> Result<()> {
        let args = ["clone", "--", address, &to.to_string_lossy()];
        let mut command = Command::new("git");
        command.env("GIT_TERMINAL_PROMPT", "0").env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes").env("PATH", crate::paths::child_path());
        Self::go(command, &args, Some(progress)).map(|_| ())
    }

    pub(crate) fn command(&self) -> Command {
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(&self.root)
            // With rerere git remembers how a conflict was resolved, for when a rebase brings it up again.
            .args(["-c", "core.quotepath=false", "-c", "rerere.enabled=true"])
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_EDITOR", "true")
            .env("PATH", crate::paths::child_path());
        command
    }

    pub(crate) fn run(&self, args: &[&str]) -> Result<Vec<u8>> {
        self.run_as(self.command(), args)
    }

    /// For a command that needs an environment of its own.
    pub(crate) fn run_as(&self, command: Command, args: &[&str]) -> Result<Vec<u8>> {
        Self::go(command, args, self.progress.as_ref())
    }

    fn go(mut command: Command, args: &[&str], progress: Option<&Progress>) -> Result<Vec<u8>> {
        let output = match (progress, args) {
            (Some(progress), [name, rest @ ..]) => {
                progress.starts(args);
                command.arg(name).args(progress::counts(name).then_some("--progress")).args(rest);
                progress::output(&mut command, progress)
            }
            _ => command.args(args).output(),
        }
        .context("git is not installed")?;
        if !output.status.success() {
            let mut message = String::from_utf8_lossy(&output.stderr).into_owned();
            if message.trim().is_empty() {
                message = String::from_utf8_lossy(&output.stdout).into_owned();
            }
            bail!("{}", message.trim().trim_start_matches("fatal: ").trim_start_matches("error: "));
        }
        Ok(output.stdout)
    }

    pub(crate) fn text(&self, args: &[&str]) -> Result<String> {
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
                        ("u", code) => {
                            status.conflicts.push(crate::vcs::Conflict { path: path.clone(), code: code.to_string(), resolved: false });
                            ChangeKind::Conflicted
                        }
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
        self.read_operation(&mut status);
        Ok(status)
    }

    pub(crate) fn relative(&self, path: &Path) -> Option<String> {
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

    /// Every working tree of the repository, as (folder, branch).
    pub fn worktrees(&self) -> Result<Vec<(PathBuf, String)>> {
        let output = self.text(&["worktree", "list", "--porcelain"])?;
        Ok(output
            .split("\n\n")
            .filter_map(|entry| {
                let field = |name: &str| entry.lines().find_map(|l| l.strip_prefix(name)).map(str::trim);
                let path = PathBuf::from(field("worktree ")?);
                let branch = field("branch ").map(|b| b.trim_start_matches("refs/heads/").to_string()).unwrap_or_else(|| field("HEAD ").unwrap_or_default().chars().take(8).collect());
                Some((path.canonicalize().unwrap_or(path), branch))
            })
            .collect())
    }

    /// Puts a branch, new or existing, into a folder beside this one: `shop` and `fix/login` give `shop-fix-login`.
    pub fn add_worktree(&self, branch: &str) -> Result<PathBuf> {
        self.text(&["check-ref-format", "--branch", branch]).map_err(|_| anyhow::anyhow!("{branch} is not a name for a branch"))?;
        let name = self.root.file_name().unwrap_or_default().to_string_lossy().to_string();
        let path = self.root.with_file_name(format!("{name}-{}", branch.replace('/', "-")));
        anyhow::ensure!(!path.exists(), "{} already exists", path.display());
        let target = path.to_string_lossy().to_string();
        let known = self.text(&["rev-parse", "--verify", "-q", &format!("refs/heads/{branch}")]).is_ok();
        if known { self.text(&["worktree", "add", "--", &target, branch])? } else { self.text(&["worktree", "add", "-b", branch, "--", &target])? };
        Ok(path)
    }

    pub fn branches(&self) -> Result<Vec<(String, bool)>> {
        let output = self.text(&["for-each-ref", "--sort=-committerdate", "--format=%(HEAD)%(refname:lstrip=2)", "refs/heads", "refs/remotes"])?;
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

impl Repo {
    /// Who last changed one line (from 0) of a text that may not be saved. None when it is not committed.
    pub fn blame_one(&self, path: &Path, text: &str, line: u32) -> Result<Option<BlameLine>> {
        use std::io::Write;
        let relative = self.relative(path).context("outside the repository")?;
        let range = format!("{0},{0}", line + 1);
        let mut child = self.command().args(["blame", "--porcelain", "-L", &range, "--contents", "-", "--", &relative]).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn()?;
        let mut input = child.stdin.take().context("stdin")?;
        let text = text.to_string();
        let feeder = std::thread::spawn(move || { let _ = input.write_all(text.as_bytes()); });
        let output = child.wait_with_output()?;
        let _ = feeder.join();
        let output = String::from_utf8_lossy(&output.stdout);
        let field = |name: &str| output.lines().find_map(|l| l.strip_prefix(name)).unwrap_or_default().trim().to_string();
        let hash = output.split(' ').next().unwrap_or_default().to_string();
        if hash.len() != 40 || hash.bytes().all(|b| b == b'0') {
            return Ok(None);
        }
        Ok(Some(BlameLine { hash, author: field("author "), when: ago(field("author-time ").parse().unwrap_or(0)), subject: field("summary ") }))
    }

    /// Quietly, and never waiting for a password or a passphrase.
    pub fn fetch_quietly(&self) -> Result<()> {
        let mut command = self.command();
        command.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes -o ConnectTimeout=10").env("GCM_INTERACTIVE", "never");
        self.run_as(command, &["fetch", "--no-auto-gc"]).map(|_| ())
    }
}

pub fn ago(seconds: u64) -> String {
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

/// Like `diff`, treating lines that differ only in spacing as equal.
pub fn diff_words_only(old: &str, new: &str) -> Vec<Hunk> {
    use imara_diff::{Algorithm, Diff, InternedInput};
    let squeeze = |text: &str| text.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).collect::<Vec<_>>();
    let (a, b) = (squeeze(old), squeeze(new));
    let mut input = InternedInput::default();
    input.update_before(a.iter().map(String::as_str));
    input.update_after(b.iter().map(String::as_str));
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    diff.postprocess_no_heuristic(&input);
    diff.hunks().map(|h| Hunk { old: h.before, new: h.after }).collect()
}

/// Names a change by its content, so a choice about it survives edits elsewhere in the file.
pub fn hunk_key(hunk: &Hunk, old: &str, new: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    let part = |text: &str, r: &Range<u32>| text.lines().skip(r.start as usize).take(r.len()).collect::<Vec<_>>().join("\n");
    (part(old, &hunk.old), part(new, &hunk.new), hunk.old.start).hash(&mut hasher);
    hasher.finish()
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
