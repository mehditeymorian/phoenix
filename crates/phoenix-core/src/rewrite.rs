//! Changing commits that were made already: other words, another order, fewer of them. Git's own interactive rebase
//! does the work, with a list written here instead of in an editor.
use crate::git::{Commit, Repo};
use crate::vcs::{LogQuery, Outcome};
use anyhow::{Context, Result, bail, ensure};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Keep,
    /// Becomes part of the commit before it.
    Join,
    Drop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub hash: String,
    pub act: Act,
    /// A new message, for this commit and all that join it.
    pub message: Option<String>,
}

impl Line {
    pub fn keep(hash: impl Into<String>) -> Self {
        Self { hash: hash.into(), act: Act::Keep, message: None }
    }
}

impl Repo {
    /// The commits from `hash` to the one checked out, oldest first. An error says why they cannot be changed.
    pub fn editable(&self, hash: &str) -> Result<Vec<Commit>> {
        ensure!(self.run(&["merge-base", "--is-ancestor", hash, "HEAD"]).is_ok(), "This commit is not on the branch that is checked out");
        let range = if self.run(&["rev-parse", "-q", "--verify", &format!("{hash}^")]).is_ok() { format!("{hash}^..HEAD") } else { "HEAD".into() };
        let mut commits = self.log(&LogQuery { limit: 500, range: Some(range), ..Default::default() })?;
        ensure!(commits.len() < 500, "That is too far back to change");
        ensure!(commits.iter().all(|c| c.parents.len() < 2), "There is a merge among these commits, and changing them would undo it");
        commits.reverse();
        Ok(commits)
    }

    /// The remote branches that have a commit already, so others may have it too.
    pub fn published(&self, hash: &str) -> Vec<String> {
        let names = self.text(&["for-each-ref", "--contains", hash, "--format=%(refname:short)", "refs/remotes"]).unwrap_or_default();
        names.lines().filter(|n| n.contains('/') && !n.ends_with("/HEAD")).map(str::to_string).collect()
    }

    pub fn message(&self, hash: &str) -> Result<String> {
        Ok(self.text(&["log", "-1", "--format=%B", hash])?.trim_end().to_string())
    }

    /// Replaces everything from the oldest of `lines` to the current commit by these lines, oldest first.
    /// Uncommitted work is put aside meanwhile.
    pub fn rewrite(&self, from: &str, lines: &[Line]) -> Result<Outcome> {
        let status = self.status()?;
        ensure!(status.operation.is_none(), "Finish or abort the current operation first");
        self.editable(from)?;
        let kept: Vec<&Line> = lines.iter().filter(|l| l.act != Act::Drop).collect();
        let first = kept.first().context("That would drop every commit. To go back to an older one, move the branch there.")?;
        ensure!(first.act == Act::Keep, "The first commit has nothing before it to join");
        // Kept until the next time: a rebase that stops at a conflict still needs its messages.
        let folder = self.dir.join("phoenix-rewrite");
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder)?;
        let quoted = |path: &std::path::Path| format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"));
        let mut list = String::new();
        let mut say: Option<String> = None;
        for (i, line) in lines.iter().enumerate() {
            if line.act == Act::Drop {
                list += &format!("drop {}\n", line.hash);
                continue;
            }
            if line.act == Act::Keep {
                list += &say.take().unwrap_or_default();
            }
            list += &format!("{} {}\n", if line.act == Act::Keep { "pick" } else { "fixup" }, line.hash);
            if let Some(message) = &line.message {
                ensure!(!message.trim().is_empty(), "A commit needs a message");
                let file = folder.join(format!("{i}.txt"));
                std::fs::write(&file, message.trim_end().to_string() + "\n")?;
                // Only the words change, so the checks that guard code have nothing to say.
                say = Some(format!("exec git commit --amend --no-verify --allow-empty -q -F {}\n", quoted(&file)));
            }
        }
        list += &say.unwrap_or_default();
        let todo = folder.join("list");
        std::fs::write(&todo, list)?;
        let editor = format!("sequence.editor=cp {}", quoted(&todo));
        let parent = format!("{from}^");
        let root = self.run(&["rev-parse", "-q", "--verify", &parent]).is_err();
        self.may_collide(&["-c", &editor, "-c", "rebase.missingCommitsCheck=ignore", "-c", "rebase.autoSquash=false", "rebase", "-i", "--autostash", "--empty=drop", if root { "--root" } else { &parent }])
    }

    /// Adds changes that are not committed yet to an older commit.
    pub fn amend_into(&self, hash: &str, whole: &[String], partial: &[(String, String)]) -> Result<Outcome> {
        let commits = self.editable(hash)?;
        self.commit_parts(whole, partial, "Goes into an earlier commit", false)?;
        let fix = self.text(&["rev-parse", "HEAD"])?.trim().to_string();
        let mut lines: Vec<Line> = commits.into_iter().map(|c| Line::keep(c.hash)).collect();
        lines.insert(1, Line { hash: fix.clone(), act: Act::Join, message: None });
        // If later commits collide with this and the user gives up, the changes go back to being changes.
        let note = self.dir.join("phoenix-fixup");
        std::fs::write(&note, &fix)?;
        let result = self.rewrite(hash, &lines);
        if result.is_err() {
            self.release_fixup();
        }
        if !matches!(result, Ok(Outcome::Conflicts)) {
            let _ = std::fs::remove_file(note);
        }
        result
    }

    /// Takes back the commit that `amend_into` made for its own use, when it is still the latest.
    pub(crate) fn release_fixup(&self) {
        let note = self.dir.join("phoenix-fixup");
        let Ok(fix) = std::fs::read_to_string(&note) else { return };
        let _ = std::fs::remove_file(note);
        if self.text(&["rev-parse", "HEAD"]).is_ok_and(|h| h.trim() == fix) {
            let _ = self.run(&["reset", "-q", "--mixed", "HEAD^"]);
        }
    }

    // ---------------------------------------------------------------- looking ahead

    /// The branch others work from: what the server calls its main one, or the usual names.
    pub fn trunk(&self) -> Option<String> {
        if let Ok(name) = self.text(&["symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD"]) {
            return Some(name.trim().to_string());
        }
        let exists = |n: &&str| self.run(&["rev-parse", "-q", "--verify", n]).is_ok();
        ["origin/main", "origin/master", "main", "master"].into_iter().find(exists).map(str::to_string)
    }

    /// Commits only in the first, and only in the second.
    pub fn distance(&self, a: &str, b: &str) -> Result<(u32, u32)> {
        let text = self.text(&["rev-list", "--left-right", "--count", &format!("{a}...{b}")])?;
        let mut numbers = text.split_whitespace().map(|n| n.parse().unwrap_or(0));
        Ok((numbers.next().unwrap_or(0), numbers.next().unwrap_or(0)))
    }

    /// Merges two branches without touching any file, and gives the files that would collide with whether all of
    /// their conflicts have a sure answer. None when this git is too old to tell.
    pub fn forecast(&self, packs: Option<&crate::pack::Registry>, ours: &str, theirs: &str) -> Option<Vec<(String, bool)>> {
        let output = self.command().args(["merge-tree", "--write-tree", "--no-messages", "-z", ours, theirs]).output().ok()?;
        match output.status.code() {
            Some(0) => return Some(Vec::new()),
            Some(1) => {}
            _ => return None,
        }
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        // A tree, then `mode blob stage<tab>path` for every side of every conflict.
        let mut files: Vec<(String, [Option<String>; 3])> = Vec::new();
        for entry in text.split('\0').skip(1).filter(|e| !e.is_empty()) {
            let Some((about, path)) = entry.split_once('\t') else { continue };
            let mut words = about.split(' ');
            let (Some(blob), Some(stage)) = (words.nth(1), words.next().and_then(|s| s.parse::<usize>().ok()).filter(|s| (1..=3).contains(s))) else { continue };
            if files.last().is_none_or(|f| f.0 != path) {
                files.push((path.to_string(), Default::default()));
            }
            files.last_mut()?.1[stage - 1] = Some(blob.to_string());
        }
        let read = |blob: &Option<String>| blob.as_ref().map_or(Some(String::new()), |b| String::from_utf8(self.run(&["cat-file", "blob", b]).ok()?).ok());
        let simple = |path: &str, sides: &[Option<String>; 3]| {
            let [Some(b), Some(o), Some(t)] = [read(&sides[0]), read(&sides[1]), read(&sides[2])] else { return false };
            sides[1].is_some() && sides[2].is_some() && crate::resolve::answers(packs, path.as_ref(), &b, &o, &t).iter().all(|a| a.as_ref().is_some_and(|a| a.sure))
        };
        Some(files.into_iter().enumerate().map(|(i, (path, sides))| { let easy = i < 30 && simple(&path, &sides); (path, easy) }).collect())
    }

    /// Branches whose work is done: merged into `trunk`, or gone from the server. With the reason.
    pub fn finished_branches(&self, trunk: &str) -> Result<Vec<(String, &'static str)>> {
        let merged = self.text(&["for-each-ref", "--merged", trunk, "--format=%(refname:short)", "refs/heads"])?;
        let merged: Vec<&str> = merged.lines().collect();
        let list = self.text(&["for-each-ref", "--format=%(refname:short)%1f%(worktreepath)%1f%(upstream:track)", "refs/heads"])?;
        let local = trunk.split_once('/').map_or(trunk, |t| t.1);
        Ok(list
            .lines()
            .filter_map(|line| {
                let mut fields = line.split('\x1f');
                let (name, tree, track) = (fields.next()?, fields.next()?, fields.next()?);
                if !tree.is_empty() || name == local || ["main", "master", "develop"].contains(&name) {
                    return None;
                }
                let why = if merged.contains(&name) { "merged" } else if track == "[gone]" { "deleted on the server" } else { return None };
                Some((name.to_string(), why))
            })
            .collect())
    }

    // ---------------------------------------------------------------- the server

    /// Replaces the branch on the server by ours, unless someone else has pushed there since we last looked.
    pub fn push_over(&self) -> Result<()> {
        self.run(&["push", "--force-with-lease", "--force-if-includes"]).map(|_| ())
    }

    // ---------------------------------------------------------------- patches

    pub fn patch_of(&self, hash: &str) -> Result<String> {
        self.text(&["format-patch", "-1", "--stdout", hash])
    }

    /// Applies a patch to the files. What does not fit becomes a conflict where git knows the original.
    pub fn apply_patch(&self, patch: &str) -> Result<Outcome> {
        let file = self.dir.join("phoenix.patch");
        std::fs::write(&file, if patch.ends_with('\n') { patch.to_string() } else { format!("{patch}\n") })?;
        let name = file.to_string_lossy().to_string();
        let result = self.may_collide(&["apply", "--3way", "--whitespace=nowarn", &name]).or_else(|_| self.run(&["apply", "--whitespace=nowarn", &name]).map(|_| Outcome::Done));
        let _ = std::fs::remove_file(file);
        result
    }

    pub fn remove_worktree(&self, path: &std::path::Path) -> Result<()> {
        self.run(&["worktree", "remove", "--", &path.to_string_lossy()]).map(|_| ())
    }

    /// The commits that changed these lines (from 0) as they are in the last commit.
    pub fn line_history(&self, path: &str, lines: std::ops::Range<u32>) -> Result<Vec<Commit>> {
        let range = format!("-L{},{}:{path}", lines.start + 1, lines.end.max(lines.start + 1));
        if range.contains('\n') {
            bail!("the path has a line break");
        }
        self.log_with(&["-n200", "-s", &range])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::undo::Risk;
    use crate::vcs::tests::{diverged, repo, save};

    fn subjects(r: &Repo) -> Vec<String> {
        r.log(&LogQuery { limit: 50, ..Default::default() }).unwrap().into_iter().map(|c| c.subject).collect()
    }

    #[test]
    fn commits_change_words_order_and_number() {
        let (r, _f) = repo("rewrite");
        for (file, text) in [("a", "one"), ("b", "two"), ("c", "three"), ("d", "four")] {
            save(&r, file, "x\n", text);
        }
        std::fs::write(r.root.join("a"), "not committed\n").unwrap();
        let c = r.editable(&r.log(&LogQuery { limit: 9, ..Default::default() }).unwrap()[3].hash).unwrap();
        assert_eq!(c.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(), ["one", "two", "three", "four"]);
        let h = |i: usize| c[i].hash.clone();
        let lines = [
            Line { message: Some("# First\n\nIt's a body".into()), ..Line::keep(h(0)) },
            Line::keep(h(3)),
            Line { hash: h(1), act: Act::Join, message: None },
            Line { hash: h(2), act: Act::Drop, message: None },
        ];
        assert_eq!(r.recorded("Edited", Risk::None, |r| r.rewrite(&h(0), &lines)).unwrap(), Outcome::Done);
        assert_eq!(subjects(&r), ["four", "# First"]);
        assert_eq!(r.message("HEAD^").unwrap(), "# First\n\nIt's a body");
        assert!(r.root.join("b").exists() && !r.root.join("c").exists());
        assert_eq!(std::fs::read_to_string(r.root.join("a")).unwrap(), "not committed\n");
        // And back again, with the uncommitted work still there.
        assert_eq!(r.undo().unwrap(), "Edited");
        assert_eq!(subjects(&r), ["four", "three", "two", "one"]);
        assert_eq!(std::fs::read_to_string(r.root.join("a")).unwrap(), "not committed\n");
        assert_eq!(r.redo().unwrap(), "Edited");
        assert_eq!(subjects(&r).len(), 2);
        assert!(r.rewrite(&r.text(&["rev-parse", "HEAD"]).unwrap().trim().to_string(), &[]).is_err());
    }

    #[test]
    fn changes_go_into_an_older_commit() {
        let (r, _f) = repo("into");
        save(&r, "a", "1\n", "one");
        save(&r, "b", "1\n", "two");
        std::fs::write(r.root.join("a"), "1\n2\n").unwrap();
        let old = r.text(&["rev-parse", "HEAD^"]).unwrap().trim().to_string();
        r.amend_into(&old, &["a".into()], &[]).unwrap();
        assert_eq!(subjects(&r), ["two", "one"]);
        assert_eq!(r.text_at("HEAD^", "a").unwrap(), "1\n2\n");
        assert!(r.status().unwrap().changes.is_empty());
        // Later commits changed the same place: it stops, and giving up leaves everything as it was.
        save(&r, "a", "1\nlater\n", "three");
        std::fs::write(r.root.join("a"), "1\nother\n").unwrap();
        let (tip, old) = (r.text(&["rev-parse", "HEAD"]).unwrap(), r.text(&["rev-parse", "HEAD^^"]).unwrap().trim().to_string());
        assert_eq!(r.amend_into(&old, &["a".into()], &[]).unwrap(), Outcome::Conflicts);
        r.abort_operation().unwrap();
        assert_eq!((r.text(&["rev-parse", "HEAD"]).unwrap(), std::fs::read_to_string(r.root.join("a")).unwrap().as_str()), (tip, "1\nother\n"));
        assert_eq!(r.status().unwrap().changes.len(), 1);
    }

    #[test]
    fn a_merge_is_foreseen_and_taken_back() {
        let (r, _f) = diverged("foresee");
        assert_eq!(r.forecast(None, "main", "feature").unwrap(), [("a.txt".to_string(), false)]);
        assert_eq!(r.forecast(None, "main", "main").unwrap(), []);
        assert_eq!(r.distance("main", "feature").unwrap(), (1, 1));
        let tip = r.text(&["rev-parse", "HEAD"]).unwrap();
        assert_eq!(r.recorded("Merged feature", Risk::None, |r| r.merge("feature")).unwrap(), Outcome::Conflicts);
        assert!(r.undoable().0.is_none(), "it has not ended yet");
        r.take_side("a.txt", false).unwrap();
        assert_eq!(r.continue_operation().unwrap(), Outcome::Done);
        assert_eq!(r.finished_branches("main").unwrap(), [("feature".to_string(), "merged")]);
        assert_eq!(r.undo().unwrap(), "Merged feature");
        assert_eq!(r.text(&["rev-parse", "HEAD"]).unwrap(), tip);
        assert!(r.undo().is_err());
    }

    #[test]
    fn work_that_was_thrown_away_comes_back() {
        let (r, _f) = repo("undo");
        save(&r, "a", "1\n", "one");
        save(&r, "a", "2\n", "two");
        std::fs::write(r.root.join("a"), "3\n").unwrap();
        std::fs::write(r.root.join("new"), "n\n").unwrap();
        let changes = r.status().unwrap().changes;
        r.recorded("Discarded", Risk::Files(changes.clone()), |r| r.rollback(&changes).map(|_| Outcome::Done)).unwrap();
        assert!(!r.root.join("new").exists() && std::fs::read_to_string(r.root.join("a")).unwrap() == "2\n");
        r.undo().unwrap();
        assert!(r.root.join("new").exists() && std::fs::read_to_string(r.root.join("a")).unwrap() == "3\n");
        assert_eq!(r.status().unwrap().changes, changes);

        r.recorded("Reset", Risk::Work, |r| r.reset("HEAD^", "--hard").map(|_| Outcome::Done)).unwrap();
        assert_eq!(std::fs::read_to_string(r.root.join("a")).unwrap(), "1\n");
        r.undo().unwrap();
        assert_eq!((std::fs::read_to_string(r.root.join("a")).unwrap().as_str(), subjects(&r).len()), ("3\n", 2));

        // A commit goes back to being changes.
        r.recorded("Committed", Risk::Commit, |r| r.commit(&["a".into()], "three", false).map(|_| Outcome::Done)).unwrap();
        assert_eq!(subjects(&r).len(), 3);
        r.undo().unwrap();
        assert_eq!(r.status().unwrap().changes, changes);
        r.redo().unwrap();
        assert_eq!(subjects(&r)[0], "three");

        // Branches and stashes.
        r.recorded("Branch", Risk::None, |r| r.create_branch("side").map(|_| Outcome::Done)).unwrap();
        save(&r, "a", "side\n", "on side");
        r.checkout("main").unwrap();
        r.recorded("Deleted", Risk::None, |r| r.delete_branch("side", true).map(|_| Outcome::Done)).unwrap();
        r.undo().unwrap();
        assert!(r.branches().unwrap().iter().any(|b| b.0 == "side"));
        assert!(r.undo().unwrap_err().to_string().contains("side has moved"));
        std::fs::write(r.root.join("a"), "4\n").unwrap();
        r.stash("kept").unwrap();
        r.recorded("Dropped", Risk::Stash("stash@{0}".into()), |r| r.drop_stash("stash@{0}").map(|_| Outcome::Done)).unwrap();
        r.undo().unwrap();
        assert!(r.stashes().unwrap()[0].message.contains("kept"));
    }

    #[test]
    fn patches_travel_and_lines_remember() {
        let (r, _f) = repo("patch");
        save(&r, "a", "1\n2\n3\n", "one");
        save(&r, "a", "1\ntwo\n3\n", "changes the second line");
        save(&r, "a", "1\ntwo\nthree\n", "changes the third");
        let patch = r.patch_of("HEAD^").unwrap();
        r.reset("HEAD^^", "--hard").unwrap();
        r.apply_patch(patch.trim_end()).unwrap();
        assert_eq!(std::fs::read_to_string(r.root.join("a")).unwrap(), "1\ntwo\n3\n");
        r.reset("ORIG_HEAD", "--hard").unwrap();
        let found: Vec<String> = r.line_history("a", 1..2).unwrap().into_iter().map(|c| c.subject).collect();
        assert_eq!(found, ["changes the second line", "one"]);
    }
}
