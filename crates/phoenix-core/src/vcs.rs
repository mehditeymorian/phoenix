//! Git operations that can stop halfway: merging, rebasing, picking, and resolving what collided.
//! Also history, comparison, stashes, and committing part of a file.
use crate::git::{Change, ChangeKind, Commit, Repo, Status};
use anyhow::{Context, Result, bail};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationKind {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Operation {
    pub kind: OperationKind,
    /// Commit `step` of `total`, for a rebase.
    pub step: u32,
    pub total: u32,
    /// What each side is, in words. In a rebase git calls your own commit "theirs"; these names do not.
    pub ours: String,
    pub theirs: String,
}

impl Operation {
    pub fn title(&self) -> String {
        match self.kind {
            OperationKind::Merge => format!("Merging {} into {}", self.theirs, self.ours),
            OperationKind::Rebase => format!("Rebasing onto {}, commit {} of {}", self.ours, self.step, self.total),
            OperationKind::CherryPick => format!("Cherry-picking {}", self.theirs),
            OperationKind::Revert => format!("Reverting {}", self.theirs),
        }
    }
    fn command(&self) -> &'static str {
        match self.kind {
            OperationKind::Merge => "merge",
            OperationKind::Rebase => "rebase",
            OperationKind::CherryPick => "cherry-pick",
            OperationKind::Revert => "revert",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Conflict {
    pub path: String,
    /// Git's two letters: `UU` both changed, `DU` we deleted and they changed, and so on.
    pub code: String,
    pub resolved: bool,
}

impl Conflict {
    pub fn describe(&self) -> &'static str {
        match self.code.as_str() {
            _ if self.resolved => "resolved",
            "UU" => "both changed",
            "AA" => "both added",
            "DU" => "you deleted, they changed",
            "UD" => "you changed, they deleted",
            "DD" => "both deleted",
            _ => "added on one side",
        }
    }
    /// Whether there are two texts to merge.
    pub fn mergeable(&self) -> bool {
        matches!(self.code.as_str(), "UU" | "AA")
    }
}

/// How an operation that may collide ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Conflicts,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LogQuery {
    pub limit: usize,
    pub path: Option<String>,
    /// Every branch, not only the current one.
    pub all: bool,
    /// Matches the message, the author, or a hash.
    pub text: String,
    /// A range such as `main..feature`.
    pub range: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stash {
    pub name: String,
    pub message: String,
    pub when: String,
}

pub struct Comparison {
    /// Commits only in the first, and only in the second.
    pub left: Vec<Commit>,
    pub right: Vec<Commit>,
    pub changes: Vec<Change>,
}

fn name_status(output: &str) -> Vec<Change> {
    let mut fields = output.split('\0').filter(|f| !f.is_empty());
    let mut changes = Vec::new();
    while let (Some(code), Some(path)) = (fields.next(), fields.next()) {
        let kind = match code {
            "A" => ChangeKind::Added,
            "D" => ChangeKind::Deleted,
            "U" => ChangeKind::Conflicted,
            _ => ChangeKind::Modified,
        };
        changes.push(Change { path: path.to_string(), kind });
    }
    changes
}

impl Repo {
    fn file(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.join(name)).ok().map(|t| t.trim().to_string())
    }

    /// `1a2b3c4 Subject`.
    fn describe(&self, revision: &str) -> String {
        self.text(&["log", "-1", "--format=%h %s", revision]).map(|t| t.trim().to_string()).unwrap_or_else(|_| revision.to_string())
    }

    fn name_of(&self, revision: &str) -> String {
        let names = self.text(&["for-each-ref", "--points-at", revision, "--format=%(refname:short)", "refs/heads", "refs/remotes"]).unwrap_or_default();
        names.lines().next().map(str::to_string).unwrap_or_else(|| self.describe(revision))
    }

    pub(crate) fn read_operation(&self, status: &mut Status) {
        let branch = status.branch.clone();
        let picked = |kind, head: &str, message: String| Operation { kind, step: 0, total: 0, ours: head.to_string(), theirs: message };
        let rebase = ["rebase-merge", "rebase-apply"].into_iter().find(|d| self.dir.join(d).is_dir());
        status.operation = if let Some(folder) = rebase {
            let number = |names: [&str; 2]| names.iter().find_map(|n| self.file(&format!("{folder}/{n}"))?.parse().ok()).unwrap_or(1);
            let onto = self.file(&format!("{folder}/onto")).map(|o| self.name_of(&o)).unwrap_or_default();
            if let Some(name) = self.file(&format!("{folder}/head-name")) {
                status.branch = name.trim_start_matches("refs/heads/").to_string();
            }
            Some(Operation {
                kind: OperationKind::Rebase,
                step: number(["msgnum", "next"]),
                total: number(["end", "last"]),
                ours: onto,
                theirs: self.file("REBASE_HEAD").map(|h| format!("your commit {}", self.describe(&h))).unwrap_or_else(|| "your commit".into()),
            })
        } else if let Some(head) = self.file("MERGE_HEAD") {
            let first = head.lines().next().unwrap_or_default().to_string();
            let message = self.file("MERGE_MSG").unwrap_or_default();
            let quoted = message.lines().next().and_then(|l| l.split('\'').nth(1)).map(str::to_string);
            Some(picked(OperationKind::Merge, &branch, quoted.unwrap_or_else(|| self.name_of(&first))))
        } else if let Some(head) = self.file("CHERRY_PICK_HEAD") {
            Some(picked(OperationKind::CherryPick, &branch, self.describe(&head)))
        } else {
            self.file("REVERT_HEAD").map(|head| picked(OperationKind::Revert, &branch, self.describe(&head)))
        };
        if status.operation.is_some() {
            // Git remembers what it cleared, which keeps finished files on the list and reversible.
            let output = self.text(&["ls-files", "--resolve-undo", "-z"]).unwrap_or_default();
            for entry in output.split('\0') {
                let Some((_, path)) = entry.split_once('\t') else { continue };
                if !status.conflicts.iter().any(|c| c.path == path) {
                    status.conflicts.push(Conflict { path: path.to_string(), code: "UU".into(), resolved: true });
                }
            }
        }
        status.conflicts.sort_by(|a, b| a.path.cmp(&b.path));
    }

    pub(crate) fn may_collide(&self, args: &[&str]) -> Result<Outcome> {
        match self.run(args) {
            Ok(_) => Ok(Outcome::Done),
            Err(error) => {
                let status = self.status()?;
                if status.conflicts.iter().any(|c| !c.resolved) { Ok(Outcome::Conflicts) } else { Err(error) }
            }
        }
    }

    pub fn merge(&self, branch: &str) -> Result<Outcome> {
        self.may_collide(&["merge", "--no-edit", branch])
    }
    pub fn rebase(&self, onto: &str) -> Result<Outcome> {
        self.may_collide(&["rebase", onto])
    }
    pub fn cherry_pick(&self, hash: &str) -> Result<Outcome> {
        self.may_collide(&["cherry-pick", "-x", hash])
    }
    pub fn revert(&self, hash: &str) -> Result<Outcome> {
        self.may_collide(&["revert", "--no-edit", hash])
    }

    /// `how` is `--ff-only`, `--no-rebase` or `--rebase`.
    pub fn pull(&self, how: &str) -> Result<Outcome> {
        self.may_collide(&["pull", "--no-edit", how])
    }
    pub fn fetch(&self) -> Result<()> {
        self.run(&["fetch", "--all", "--prune"]).map(|_| ())
    }

    /// Carries on after the conflicts are resolved. A rebase may stop again at a later commit.
    pub fn continue_operation(&self) -> Result<Outcome> {
        self.carry_on().inspect(|o| self.operation_ended(*o))
    }

    fn carry_on(&self) -> Result<Outcome> {
        let status = self.status()?;
        let operation = status.operation.context("there is nothing to continue")?;
        if let Some(left) = status.conflicts.iter().find(|c| !c.resolved) {
            bail!("{} still has conflicts", left.path);
        }
        if operation.kind == OperationKind::Merge {
            return self.run(&["commit", "--no-edit"]).map(|_| Outcome::Done);
        }
        // Nothing left of this commit: git wants it skipped, not committed empty.
        if self.run(&["diff", "--cached", "--quiet"]).is_ok() && operation.kind != OperationKind::Revert {
            return self.may_collide(&[operation.command(), "--skip"]);
        }
        self.may_collide(&[operation.command(), "--continue"])
    }

    pub fn abort_operation(&self) -> Result<()> {
        let operation = self.status()?.operation.context("there is nothing to abort")?;
        self.run(&[operation.command(), "--abort"])?;
        self.operation_aborted();
        self.release_fixup();
        Ok(())
    }

    pub fn skip_commit(&self) -> Result<Outcome> {
        let operation = self.status()?.operation.context("there is nothing to skip")?;
        self.may_collide(&[operation.command(), "--skip"]).inspect(|o| self.operation_ended(*o))
    }

    // ---------------------------------------------------------------- conflicts

    /// The common ancestor, our text and theirs.
    pub fn conflict_texts(&self, path: &str) -> Result<[String; 3]> {
        let stage = |n: u8| -> Result<String> {
            let bytes = self.run(&["show", &format!(":{n}:{path}")])?;
            String::from_utf8(bytes).ok().filter(|t| !t.contains('\0')).context("this is a binary file; take one side")
        };
        let base = match stage(1) {
            Err(error) if error.to_string().contains("binary") => return Err(error),
            other => other.unwrap_or_default(),
        };
        Ok([base, stage(2)?, stage(3)?])
    }

    pub fn resolve_with(&self, path: &str, text: &str) -> Result<()> {
        let full = self.root.join(path);
        // Keep the line endings the file has on disk.
        let crlf = std::fs::read_to_string(&full).is_ok_and(|t| t.contains("\r\n"));
        std::fs::write(&full, if crlf { text.replace("\r\n", "\n").replace('\n', "\r\n") } else { text.to_string() })?;
        self.run(&["add", "--", path]).map(|_| ())
    }

    /// Takes one whole side of a file, which may mean deleting it.
    pub fn take_side(&self, path: &str, ours: bool) -> Result<()> {
        let stage = if ours { 2 } else { 3 };
        if self.run(&["cat-file", "-e", &format!(":{stage}:{path}")]).is_err() {
            return self.run(&["rm", "-q", "-f", "--ignore-unmatch", "--", path]).map(|_| ());
        }
        self.run(&["checkout", if ours { "--ours" } else { "--theirs" }, "--", path])?;
        self.run(&["add", "--", path]).map(|_| ())
    }

    /// Brings a resolved conflict back, with its markers.
    pub fn unresolve(&self, path: &str) -> Result<()> {
        self.run(&["update-index", "--unresolve", "--", path])?;
        // Fails harmlessly when one side had deleted the file.
        let _ = self.run(&["checkout", "-m", "--", path]);
        Ok(())
    }

    /// The commits behind each side of a conflict, newest first: ours, then theirs.
    pub fn conflict_history(&self, path: &str) -> [Vec<Commit>; 2] {
        let other = ["MERGE_HEAD", "REBASE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD"].into_iter().find(|n| self.dir.join(n).exists());
        let Some(other) = other else { return Default::default() };
        let log = |range: String| self.log(&LogQuery { limit: 6, path: Some(path.into()), range: Some(range), ..Default::default() }).unwrap_or_default();
        let theirs = if other == "MERGE_HEAD" { log("HEAD..MERGE_HEAD".into()) } else { log(format!("{other}^..{other}")) };
        [log(format!("{other}..HEAD")), theirs]
    }

    /// Where an unfinished merge of one file is kept between sessions.
    pub fn merge_draft(&self, path: &str) -> std::path::PathBuf {
        self.dir.join("phoenix-merge").join(path.replace('/', "%"))
    }

    // ---------------------------------------------------------------- history

    pub(crate) fn log_with(&self, more: &[&str]) -> Result<Vec<Commit>> {
        let mut args = vec!["log", "--date=format:%d %b %Y %H:%M", "--pretty=format:%H%x1f%P%x1f%an%x1f%ad%x1f%s%x1f%D%x1e"];
        args.extend(more);
        Ok(parse_log(&self.text(&args)?))
    }

    pub fn log(&self, query: &LogQuery) -> Result<Vec<Commit>> {
        let words = Words::read(&query.text);
        if words.narrow() {
            return self.log_with(&words.args(query).iter().map(String::as_str).collect::<Vec<_>>());
        }
        let limit = format!("-n{}", query.limit.max(1));
        let mut args = vec!["log", &limit, "--date=format:%d %b %Y %H:%M", "--pretty=format:%H%x1f%P%x1f%an%x1f%ad%x1f%s%x1f%D%x1e"];
        let text = query.text.trim().to_string();
        let grep = format!("--grep={text}");
        if !text.is_empty() {
            args.extend(["--regexp-ignore-case", "--fixed-strings", &grep]);
        }
        if query.all && query.range.is_none() {
            args.extend(["--branches", "--remotes", "--tags", "HEAD"]);
        } else if query.path.is_none() {
            args.push("--topo-order");
        }
        if let Some(range) = &query.range {
            args.push(range);
        }
        if let Some(path) = &query.path {
            // `--follow` tracks renames but only along one line of history.
            if query.range.is_none() {
                args.push("--follow");
            }
            args.extend(["--", path]);
        }
        let mut commits = parse_log(&self.text(&args)?);
        if !text.is_empty() {
            // The same words may name an author or a commit.
            let author = format!("--author={text}");
            let mut more: Vec<&str> = args.iter().copied().filter(|a| *a != grep).collect();
            more.insert(2, &author);
            commits.extend(parse_log(&self.text(&more).unwrap_or_default()));
            if text.len() >= 4 && text.bytes().all(|b| b.is_ascii_hexdigit()) {
                commits.splice(0..0, parse_log(&self.text(&["log", "-1", args[2], args[3], &text]).unwrap_or_default()));
            }
            let mut seen = std::collections::HashSet::new();
            commits.retain(|c| seen.insert(c.hash.clone()));
        }
        Ok(if query.all { children_first(commits) } else { commits })
    }

    /// What differs between two revisions. Without `to`, the files on disk.
    pub fn compare(&self, from: &str, to: Option<&str>) -> Result<Comparison> {
        let log = |range: String| self.log(&LogQuery { limit: 300, range: Some(range), ..Default::default() });
        let tip = to.unwrap_or("HEAD");
        let mut args = vec!["diff", "--name-status", "--no-renames", "-z", from];
        args.extend(to);
        Ok(Comparison { left: log(format!("{tip}..{from}"))?, right: log(format!("{from}..{tip}"))?, changes: name_status(&self.text(&args)?) })
    }

    pub fn reset(&self, hash: &str, mode: &str) -> Result<()> {
        self.run(&["reset", "-q", mode, hash]).map(|_| ())
    }
    pub fn tag(&self, name: &str, hash: &str) -> Result<()> {
        self.run(&["tag", name, hash]).map(|_| ())
    }
    pub fn branch_at(&self, name: &str, hash: &str) -> Result<()> {
        self.run(&["switch", "-c", name, hash]).map(|_| ())
    }
    pub fn rename_branch(&self, old: &str, new: &str) -> Result<()> {
        self.run(&["branch", "-m", old, new]).map(|_| ())
    }
    /// Refuses to lose commits that are nowhere else unless forced.
    pub fn delete_branch(&self, name: &str, force: bool) -> Result<()> {
        self.run(&["branch", if force { "-D" } else { "-d" }, name]).map(|_| ())
    }
    pub fn checkout_commit(&self, hash: &str) -> Result<()> {
        self.run(&["switch", "--detach", hash]).map(|_| ())
    }
    /// Puts one file back to how it was in a commit.
    pub fn restore_from(&self, hash: &str, path: &str) -> Result<()> {
        self.run(&["checkout", hash, "--", path]).map(|_| ())
    }

    // ---------------------------------------------------------------- stashes

    pub fn stashes(&self) -> Result<Vec<Stash>> {
        let output = self.text(&["stash", "list", "--format=%gd%x1f%gs%x1f%ct"])?;
        Ok(output
            .lines()
            .filter_map(|line| {
                let mut fields = line.split('\x1f');
                let (name, message) = (fields.next()?.to_string(), fields.next()?.to_string());
                Some(Stash { name, message, when: crate::git::ago(fields.next()?.parse().unwrap_or(0)) })
            })
            .collect())
    }
    pub fn stash(&self, message: &str) -> Result<()> {
        self.stash_files(message, &[])
    }
    /// Puts away only these files, or everything when there are none.
    pub fn stash_files(&self, message: &str, paths: &[String]) -> Result<()> {
        let mut args = vec!["stash", "push", "--include-untracked"];
        if !message.trim().is_empty() {
            args.extend(["-m", message]);
        }
        if !paths.is_empty() {
            args.push("--");
            args.extend(paths.iter().map(String::as_str));
        }
        self.run(&args).map(|_| ())
    }
    /// Applies a stash. It is dropped only after it applied cleanly.
    pub fn unstash(&self, name: &str, drop: bool) -> Result<Outcome> {
        let outcome = self.may_collide(&["stash", "apply", name])?;
        if drop && outcome == Outcome::Done {
            self.drop_stash(name)?;
        }
        Ok(outcome)
    }
    pub fn drop_stash(&self, name: &str) -> Result<()> {
        self.run(&["stash", "drop", "-q", name]).map(|_| ())
    }

    // ---------------------------------------------------------------- parts of files

    /// Commits whole files, and for `partial` ones exactly the given text, leaving the rest in place.
    pub fn commit_parts(&self, whole: &[String], partial: &[(String, String)], message: &str, amend: bool) -> Result<()> {
        if partial.is_empty() {
            return self.commit(whole, message, amend).map(|_| ());
        }
        if message.trim().is_empty() && !amend {
            bail!("Write a commit message first");
        }
        // A private index, so what the user staged elsewhere stays staged and is not committed.
        let index = self.dir.join("phoenix-index");
        let _ = std::fs::remove_file(&index);
        let with = |args: &[&str]| {
            let mut command = self.command();
            command.env("GIT_INDEX_FILE", &index);
            self.run_as(command, args)
        };
        let work = || -> Result<()> {
            with(&["read-tree", "HEAD"])?;
            if !whole.is_empty() {
                let mut args = vec!["add", "-A", "--"];
                args.extend(whole.iter().map(String::as_str));
                with(&args)?;
            }
            for (path, text) in partial {
                use std::io::Write;
                let mut child = self
                    .command()
                    .args(["hash-object", "-w", "--stdin", "--path", path])
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .spawn()?;
                child.stdin.take().context("no input")?.write_all(text.as_bytes())?;
                let blob = String::from_utf8(child.wait_with_output()?.stdout)?.trim().to_string();
                let mode = String::from_utf8(with(&["ls-files", "-s", "--", path])?)?.split(' ').next().filter(|m| m.len() == 6).unwrap_or("100644").to_string();
                with(&["update-index", "--add", "--cacheinfo", &format!("{mode},{blob},{path}")])?;
            }
            let mut args = vec!["commit", "-m", message];
            if amend {
                args.push("--amend");
            }
            with(&args).map(|_| ())
        };
        let result = work();
        let _ = std::fs::remove_file(&index);
        result?;
        let mut args = vec!["reset", "-q", "--"];
        args.extend(whole.iter().map(String::as_str));
        args.extend(partial.iter().map(|p| p.0.as_str()));
        self.run(&args).map(|_| ())
    }
}

/// What was typed into the search of the log: plain words, and `author:`, `code:`, `branch:`, `file:`, `since:` and
/// `until:` with a value, which may be in quotes.
#[derive(Debug, Default, PartialEq)]
pub struct Words {
    plain: String,
    named: Vec<(String, String)>,
}

impl Words {
    pub fn read(text: &str) -> Self {
        let mut words = Self::default();
        let (mut parts, mut now, mut quoted) = (Vec::new(), String::new(), false);
        for c in text.chars() {
            match c {
                '"' => quoted = !quoted,
                c if c.is_whitespace() && !quoted => parts.push(std::mem::take(&mut now)),
                c => now.push(c),
            }
        }
        parts.push(now);
        for part in parts.into_iter().filter(|p| !p.is_empty()) {
            match part.split_once(':') {
                Some((name @ ("author" | "code" | "branch" | "file" | "since" | "until"), value)) => if !value.is_empty() { words.named.push((name.into(), value.into())) },
                _ => { if !words.plain.is_empty() { words.plain.push(' ') } words.plain.push_str(&part) }
            }
        }
        words
    }

    /// Whether something with a name was asked for.
    pub fn narrow(&self) -> bool {
        !self.named.is_empty()
    }

    fn args(&self, query: &LogQuery) -> Vec<String> {
        // Code is looked for exactly as it is written, and git's switch for the case is for everything. So names and
        // messages get patterns that allow both.
        let any_case = |text: &str| -> String {
            text.chars().map(|c| match c {
                c if c.is_alphabetic() => format!("[{}{}]", c.to_lowercase(), c.to_uppercase()),
                '.' | '[' | ']' | '*' | '^' | '$' | '\\' => format!("\\{c}"),
                c => c.to_string(),
            }).collect()
        };
        let mut args = vec![format!("-n{}", query.limit.max(1)), "--basic-regexp".into()];
        if !self.plain.is_empty() {
            args.push(format!("--grep={}", any_case(&self.plain)));
        }
        // `2w` is easier to type than `2 weeks ago`.
        let when = |v: &str| {
            let unit = v.chars().last().and_then(|c| [('h', "hours"), ('d', "days"), ('w', "weeks"), ('m', "months"), ('y', "years")].into_iter().find(|u| u.0 == c));
            match (v[..v.len() - v.chars().last().map_or(0, char::len_utf8)].parse::<u32>(), unit) { (Ok(n), Some((_, unit))) => format!("{n} {unit} ago"), _ => v.to_string() }
        };
        let (mut branches, mut files) = (Vec::new(), Vec::new());
        for (name, value) in &self.named {
            match name.as_str() {
                "author" => args.push(format!("--author={}", any_case(value))),
                // Commits that added or removed this text.
                "code" => args.push(format!("-S{value}")),
                "since" => args.push(format!("--since={}", when(value))),
                "until" => args.push(format!("--until={}", when(value))),
                // By part of the name, and a value never becomes an option.
                "branch" => branches.extend([format!("--branches=*{value}*"), format!("--remotes=*{value}*")]),
                _ => files.push(format!(":(icase,glob)**/*{value}*")),
            }
        }
        if !branches.is_empty() {
            args.extend(branches);
        } else if query.all {
            args.extend(["--branches", "--remotes", "--tags", "HEAD"].map(String::from));
        }
        args.push("--".into());
        args.extend(files);
        args.extend(query.path.clone());
        args
    }
}

fn parse_log(output: &str) -> Vec<Commit> {
    let record = |record: &str| {
        let mut fields = record.trim_start().split('\x1f').map(str::to_string);
        Some(Commit {
            hash: fields.next().filter(|h| !h.is_empty())?,
            parents: fields.next()?.split_whitespace().map(str::to_string).collect(),
            author: fields.next()?,
            when: fields.next()?,
            subject: fields.next()?,
            refs: fields.next()?,
        })
    };
    output.split('\x1e').filter_map(record).collect()
}

/// Puts every commit before its parents and otherwise changes nothing. Git sorts by time, and a rebase makes many
/// commits in one second.
fn children_first(commits: Vec<Commit>) -> Vec<Commit> {
    use std::cmp::Reverse;
    let place: std::collections::HashMap<&str, usize> = commits.iter().enumerate().map(|(i, c)| (c.hash.as_str(), i)).collect();
    let parents: Vec<Vec<usize>> = commits.iter().map(|c| c.parents.iter().filter_map(|p| place.get(p.as_str()).copied()).collect()).collect();
    let mut waiting = vec![0usize; commits.len()];
    parents.iter().flatten().for_each(|p| waiting[*p] += 1);
    let mut ready: std::collections::BinaryHeap<Reverse<usize>> = (0..commits.len()).filter(|i| waiting[*i] == 0).map(Reverse).collect();
    let mut order = Vec::with_capacity(commits.len());
    while let Some(Reverse(i)) = ready.pop() {
        order.push(i);
        for p in &parents[i] {
            waiting[*p] -= 1;
            if waiting[*p] == 0 {
                ready.push(Reverse(*p));
            }
        }
    }
    let mut commits: Vec<Option<Commit>> = commits.into_iter().map(Some).collect();
    order.into_iter().filter_map(|i| commits[i].take()).collect()
}

/// One row of the commit graph: the commit's lane, and lines from lanes above to lanes below.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GraphRow {
    pub lane: usize,
    /// (lane at the top, lane at the bottom, colour), where a line that starts or ends at the commit
    /// uses the commit's own lane.
    pub lines: Vec<(usize, usize, usize)>,
    pub top: Vec<(usize, usize)>,
}

/// Lays commits out in lanes, reusing a lane once its branch has ended.
pub fn graph(commits: &[Commit]) -> Vec<GraphRow> {
    // Each lane waits for one commit; the number is its colour.
    let mut lanes: Vec<Option<(String, usize)>> = Vec::new();
    let mut colours = 0;
    let known: std::collections::HashSet<&str> = commits.iter().map(|c| c.hash.as_str()).collect();
    let mut rows = Vec::with_capacity(commits.len());
    let free = |lanes: &mut Vec<Option<(String, usize)>>| lanes.iter().position(Option::is_none).unwrap_or_else(|| { lanes.push(None); lanes.len() - 1 });
    for commit in commits {
        let waiting: Vec<usize> = lanes.iter().enumerate().filter(|(_, l)| l.as_ref().is_some_and(|l| l.0 == commit.hash)).map(|(i, _)| i).collect();
        let lane = waiting.first().copied().unwrap_or_else(|| free(&mut lanes));
        let colour = lanes[lane].as_ref().map_or_else(|| { colours += 1; colours - 1 }, |l| l.1);
        // Lines arriving at this row: straight on, or bending into the commit.
        let mut row = GraphRow { lane, ..Default::default() };
        for (i, l) in lanes.iter().enumerate() {
            if let Some((_, c)) = l {
                row.top.push((i, *c));
            }
        }
        for i in &waiting {
            let c = lanes[*i].take().map_or(colour, |l| l.1);
            row.lines.push((*i, lane, c));
        }
        let through: Vec<(usize, usize)> = lanes.iter().enumerate().filter_map(|(i, l)| l.as_ref().map(|l| (i, l.1))).collect();
        row.lines.extend(through.into_iter().map(|(i, c)| (i, i, c)));
        for (n, parent) in commit.parents.iter().enumerate().filter(|(_, p)| known.contains(p.as_str())) {
            let to = match lanes.iter().position(|l| l.as_ref().is_some_and(|l| l.0 == *parent)) {
                Some(at) if n > 0 => at,
                _ if n == 0 => { lanes[lane] = Some((parent.clone(), colour)); lane }
                _ => { let at = free(&mut lanes); colours += 1; lanes[at] = Some((parent.clone(), colours - 1)); at }
            };
            row.lines.push((usize::MAX, to, lanes[to].as_ref().map_or(colour, |l| l.1)));
        }
        while lanes.last().is_some_and(Option::is_none) {
            lanes.pop();
        }
        rows.push(row);
    }
    rows
}

/// The committed text with only some of the hunks applied.
pub fn apply_hunks(old: &str, new: &str, mut take: impl FnMut(&crate::git::Hunk) -> bool) -> String {
    let (a, b) = (crate::merge::lines(old), crate::merge::lines(new));
    let (mut out, mut at) = (String::new(), 0);
    for hunk in crate::git::diff(old, new) {
        out.extend(a[at..hunk.old.start as usize].iter().copied());
        let part = if take(&hunk) { &b[hunk.new.start as usize..hunk.new.end as usize] } else { &a[hunk.old.start as usize..hunk.old.end as usize] };
        out.extend(part.iter().copied());
        at = hunk.old.end as usize;
    }
    out.extend(a[at..].iter().copied());
    out
}

/// Whether two paths name the same open file, for callers that hold absolute ones.
pub fn within(repo: &Repo, path: &Path) -> Option<String> {
    repo.relative(path)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub struct Folder(std::path::PathBuf);
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub fn repo(name: &str) -> (Repo, Folder) {
        let root = std::env::temp_dir().join(format!("phoenix-vcs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(&root).args(args).output().unwrap().status.success(), "{args:?}");
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.name", "T"]);
        git(&["config", "user.email", "t@example.com"]);
        let repo = Repo::find(&root).unwrap();
        (repo, Folder(root))
    }

    pub fn save(repo: &Repo, path: &str, text: &str, message: &str) {
        std::fs::write(repo.root.join(path), text).unwrap();
        repo.run(&["add", "-A"]).unwrap();
        repo.run(&["commit", "-qm", message]).unwrap();
    }

    /// main and feature both change line 2 of a.txt.
    pub fn diverged(name: &str) -> (Repo, Folder) {
        let (r, f) = repo(name);
        save(&r, "a.txt", "one\ntwo\nthree\n", "base");
        r.create_branch("feature").unwrap();
        save(&r, "a.txt", "one\nTWO\nthree\n", "feature side");
        r.checkout("main").unwrap();
        save(&r, "a.txt", "one\n2\nthree\n", "main side");
        (r, f)
    }

    #[test]
    fn a_merge_stops_resolves_and_can_be_reopened() {
        let (r, _f) = diverged("merge");
        assert_eq!(r.merge("feature").unwrap(), Outcome::Conflicts);
        let s = r.status().unwrap();
        let op = s.operation.unwrap();
        assert_eq!((op.kind, op.title().as_str()), (OperationKind::Merge, "Merging feature into main"));
        assert_eq!(s.conflicts, vec![Conflict { path: "a.txt".into(), code: "UU".into(), resolved: false }]);
        assert_eq!(r.conflict_texts("a.txt").unwrap(), ["one\ntwo\nthree\n", "one\n2\nthree\n", "one\nTWO\nthree\n"]);
        let [ours, theirs] = r.conflict_history("a.txt");
        assert_eq!((ours[0].subject.as_str(), theirs[0].subject.as_str()), ("main side", "feature side"));
        assert!(r.continue_operation().is_err());
        r.resolve_with("a.txt", "one\nboth\nthree\n").unwrap();
        assert!(r.status().unwrap().conflicts[0].resolved);
        r.unresolve("a.txt").unwrap();
        assert!(!r.status().unwrap().conflicts[0].resolved);
        r.take_side("a.txt", false).unwrap();
        assert_eq!(r.continue_operation().unwrap(), Outcome::Done);
        assert_eq!(r.head_text(&r.root.join("a.txt")).unwrap(), "one\nTWO\nthree\n");
        let s = r.status().unwrap();
        assert!(s.operation.is_none() && s.conflicts.is_empty());
        assert_eq!(r.log(&LogQuery { limit: 9, ..Default::default() }).unwrap()[0].parents.len(), 2);
    }

    #[test]
    fn the_log_can_be_asked_precisely() {
        let words = Words::read("fix author:\"T One\" since:2w the bug");
        assert_eq!((words.plain.as_str(), words.named.len()), ("fix the bug", 2));
        assert!(words.args(&LogQuery::default()).contains(&"--since=2 weeks ago".to_string()));
        let (r, _f) = diverged("words");
        let find = |text: &str| r.log(&LogQuery { limit: 9, all: true, text: text.into(), ..Default::default() }).unwrap().into_iter().map(|c| c.subject).collect::<Vec<_>>();
        assert_eq!(find("code:TWO author:T SIDE"), ["feature side"]);
        assert_eq!(find("branch:feat side"), ["feature side"]);
        assert_eq!(find("author:t since:1d file:A.T").len(), 3);
        assert!(find("author:nobody").is_empty());
    }

    #[test]
    fn a_child_comes_before_its_parent() {
        let c = |hash: &str, parents: &[&str]| Commit { hash: hash.into(), parents: parents.iter().map(|p| p.to_string()).collect(), author: String::new(), when: String::new(), subject: String::new(), refs: String::new() };
        let got = children_first(vec![c("d", &["c"]), c("a", &[]), c("x", &["a"]), c("c", &["b", "gone"]), c("b", &["a"])]);
        assert_eq!(got.iter().map(|c| c.hash.as_str()).collect::<String>(), "dxcba");
    }

    #[test]
    fn a_rebase_names_the_sides_properly() {
        let (r, _f) = diverged("rebase");
        r.checkout("feature").unwrap();
        assert_eq!(r.rebase("main").unwrap(), Outcome::Conflicts);
        let s = r.status().unwrap();
        let op = s.operation.unwrap();
        assert_eq!((s.branch.as_str(), op.ours.as_str(), op.step, op.total), ("feature", "main", 1, 1));
        assert!(op.theirs.starts_with("your commit") && op.theirs.ends_with("feature side"), "{}", op.theirs);
        // Taking what is already there leaves nothing of the commit, which must not get stuck.
        r.take_side("a.txt", true).unwrap();
        assert_eq!(r.continue_operation().unwrap(), Outcome::Done);
        assert!(r.status().unwrap().operation.is_none());
    }

    #[test]
    fn deleting_on_one_side_is_a_choice() {
        let (r, _f) = repo("delete");
        save(&r, "a.txt", "a\n", "base");
        r.create_branch("feature").unwrap();
        save(&r, "a.txt", "changed\n", "change");
        r.checkout("main").unwrap();
        r.run(&["rm", "-q", "a.txt"]).unwrap();
        r.run(&["commit", "-qm", "gone"]).unwrap();
        assert_eq!(r.merge("feature").unwrap(), Outcome::Conflicts);
        let c = &r.status().unwrap().conflicts[0];
        assert!(!c.mergeable() && c.describe() == "you deleted, they changed");
        r.take_side("a.txt", true).unwrap();
        assert!(!r.root.join("a.txt").exists());
        r.abort_operation().unwrap();
        assert!(r.status().unwrap().operation.is_none());
    }

    #[test]
    fn part_of_a_file_can_be_committed() {
        let (r, _f) = repo("parts");
        save(&r, "a.txt", "1\n2\n3\n4\n5\n6\n", "base");
        save(&r, "b.txt", "b\n", "b");
        let new = "one\n2\n3\n4\n5\nsix\n";
        std::fs::write(r.root.join("a.txt"), new).unwrap();
        std::fs::write(r.root.join("b.txt"), "staged\n").unwrap();
        r.run(&["add", "b.txt"]).unwrap();
        let old = r.head_text(&r.root.join("a.txt")).unwrap();
        let text = apply_hunks(&old, new, |h| h.old.start == 0);
        r.commit_parts(&[], &[("a.txt".into(), text)], "first line", false).unwrap();
        assert_eq!(r.head_text(&r.root.join("a.txt")).unwrap(), "one\n2\n3\n4\n5\n6\n");
        assert_eq!(std::fs::read_to_string(r.root.join("a.txt")).unwrap(), new);
        let left: Vec<String> = r.status().unwrap().changes.into_iter().map(|c| c.path).collect();
        assert_eq!(left, ["a.txt", "b.txt"]);
        assert_eq!(r.text(&["diff", "--cached", "--name-only"]).unwrap().trim(), "b.txt");
    }

    #[test]
    fn stashes_compare_and_graph() {
        let (r, _f) = diverged("misc");
        std::fs::write(r.root.join("new.txt"), "n\n").unwrap();
        r.stash("later").unwrap();
        assert!(!r.root.join("new.txt").exists());
        assert!(r.stashes().unwrap()[0].message.contains("later"));
        r.unstash("stash@{0}", true).unwrap();
        assert!(r.root.join("new.txt").exists() && r.stashes().unwrap().is_empty());
        let c = r.compare("main", Some("feature")).unwrap();
        assert_eq!((c.left.len(), c.right.len(), c.changes.len()), (1, 1, 1));
        let all = r.log(&LogQuery { limit: 50, all: true, ..Default::default() }).unwrap();
        let rows = graph(&all);
        assert_eq!(all.len(), 3);
        assert_eq!(rows.iter().map(|r| r.lane).collect::<Vec<_>>(), [0, 1, 0]);
        assert_eq!(r.log(&LogQuery { limit: 50, all: true, text: "FEATURE side".into(), ..Default::default() }).unwrap().len(), 1);
    }
}
