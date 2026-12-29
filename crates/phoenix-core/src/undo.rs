//! Taking back what a git command did. Before a command moves a branch or throws work away, where everything was is
//! written down in the git folder; git itself keeps the commits for weeks.
use crate::git::{Change, ChangeKind, Repo};
use crate::vcs::Outcome;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MOST: usize = 40;

/// Every local branch, and what is checked out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spot {
    /// Empty while no branch is checked out.
    pub branch: String,
    pub commit: String,
    pub branches: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Step {
    pub label: String,
    /// When it ended, in seconds.
    pub at: u64,
    before: Spot,
    after: Spot,
    /// It was a commit: taking it back leaves its changes in the files.
    commit: bool,
    /// The uncommitted work it threw away, as a commit.
    work: Option<String>,
    /// Files it threw away: the path, and the content where git had none.
    files: Vec<(String, Option<String>)>,
    /// A deleted stash: its commit and message.
    stash: Option<(String, String)>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Journal {
    done: Vec<Step>,
    undone: Vec<Step>,
    /// Stopped at conflicts, so its end is not known yet.
    waiting: Option<Step>,
}

/// What a command puts at risk besides branches.
#[derive(Default)]
pub enum Risk {
    #[default]
    None,
    Commit,
    /// Everything not committed.
    Work,
    Files(Vec<Change>),
    Stash(String),
}

impl Repo {
    fn journal(&self) -> Journal {
        std::fs::read_to_string(self.dir.join("phoenix-undo.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    fn write_journal(&self, mut journal: Journal) {
        let extra = journal.done.len().saturating_sub(MOST);
        journal.done.drain(..extra);
        if let Err(error) = std::fs::write(self.dir.join("phoenix-undo.json"), serde_json::to_string(&journal).unwrap_or_default()) {
            log::warn!("writing down what git did: {error}");
        }
    }

    fn spot(&self) -> Result<Spot> {
        let commit = self.text(&["rev-parse", "-q", "--verify", "HEAD"]).unwrap_or_default().trim().to_string();
        let branch = self.text(&["symbolic-ref", "-q", "--short", "HEAD"]).unwrap_or_default().trim().to_string();
        let list = self.text(&["for-each-ref", "--format=%(objectname) %(refname:lstrip=2)", "refs/heads"])?;
        Ok(Spot { branch, commit, branches: list.lines().filter_map(|l| l.split_once(' ')).map(|(h, n)| (n.to_string(), h.to_string())).collect() })
    }

    /// Runs a command so that it can be taken back.
    pub fn recorded(&self, label: &str, risk: Risk, work: impl FnOnce(&Repo) -> Result<Outcome>) -> Result<Outcome> {
        let mut journal = self.journal();
        if journal.waiting.is_some() {
            if self.status()?.operation.is_some() {
                // Part of what is under way, whose end is written down when it comes.
                return work(self);
            }
            // It was ended somewhere else, so how is not known.
            journal.waiting = None;
            self.write_journal(journal);
        }
        let mut step = Step { label: label.into(), before: self.spot()?, commit: matches!(risk, Risk::Commit), ..Default::default() };
        let keep = |out: &mut Option<String>| -> Result<()> {
            let hash = self.text(&["stash", "create"])?.trim().to_string();
            *out = (!hash.is_empty()).then_some(hash);
            Ok(())
        };
        match risk {
            Risk::Work => keep(&mut step.work)?,
            Risk::Files(changes) => {
                keep(&mut step.work)?;
                for change in changes {
                    let blob = if change.kind == ChangeKind::Untracked { Some(self.text(&["hash-object", "-w", "--no-filters", "--", &change.path])?.trim().to_string()) } else { None };
                    step.files.push((change.path.clone(), blob));
                }
            }
            Risk::Stash(name) => {
                let hash = self.text(&["rev-parse", &name])?.trim().to_string();
                step.stash = Some((hash, self.text(&["stash", "list", "-1", "--format=%gs", &name]).unwrap_or_default().trim().to_string()));
            }
            Risk::None | Risk::Commit => {}
        }
        let outcome = work(self)?;
        let mut journal = self.journal();
        if outcome == Outcome::Conflicts {
            journal.waiting = Some(step);
        } else {
            self.finish_step(&mut journal, step)?;
        }
        self.write_journal(journal);
        Ok(outcome)
    }

    fn finish_step(&self, journal: &mut Journal, mut step: Step) -> Result<()> {
        step.after = self.spot()?;
        step.at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        if step.after != step.before || step.work.is_some() || !step.files.is_empty() || step.stash.is_some() {
            journal.done.push(step);
            journal.undone.clear();
        }
        Ok(())
    }

    /// After continuing or skipping: the operation that stopped may have reached its end.
    pub(crate) fn operation_ended(&self, outcome: Outcome) {
        if outcome == Outcome::Done {
            let _ = std::fs::remove_file(self.dir.join("phoenix-fixup"));
            let mut journal = self.journal();
            if let Some(step) = journal.waiting.take() {
                if let Err(error) = self.finish_step(&mut journal, step) {
                    log::warn!("writing down what git did: {error:#}");
                }
                self.write_journal(journal);
            }
        }
    }

    pub(crate) fn operation_aborted(&self) {
        let mut journal = self.journal();
        if journal.waiting.take().is_some() {
            self.write_journal(journal);
        }
    }

    /// What Undo and Redo would do now.
    pub fn undoable(&self) -> (Option<Step>, Option<Step>) {
        let journal = self.journal();
        (journal.done.last().cloned(), journal.undone.last().cloned())
    }

    /// Everything that can still be taken back, the latest first.
    pub fn undo_steps(&self) -> Vec<Step> {
        self.journal().done.into_iter().rev().collect()
    }

    /// Takes back the latest command and says which it was.
    pub fn undo(&self) -> Result<String> {
        let mut journal = self.journal();
        let step = journal.done.last().cloned().context("There is nothing to undo")?;
        self.travel(&step.after, &step.before, step.commit)?;
        if let Some(work) = &step.work {
            if step.files.is_empty() {
                self.run(&["stash", "apply", "-q", work]).context("The branch is back, but the uncommitted work did not fit")?;
            }
            for (path, _) in step.files.iter().filter(|f| f.1.is_none()) {
                // Deleted by the user before it was rolled back: then it is gone in the snapshot too.
                if self.run(&["checkout", work, "--", path]).is_err() {
                    let _ = std::fs::remove_file(self.root.join(path));
                }
                let _ = self.run(&["reset", "-q", "--", path]);
            }
        }
        for (path, blob) in &step.files {
            if let Some(blob) = blob {
                let full = self.root.join(path);
                if full.exists() {
                    bail!("{path} exists again, so it was left as it is");
                }
                std::fs::create_dir_all(full.parent().unwrap_or(&self.root))?;
                std::fs::write(full, self.run(&["cat-file", "blob", blob])?)?;
            }
        }
        if let Some((hash, message)) = &step.stash {
            self.run(&["stash", "store", "-m", message, hash])?;
        }
        journal.done.pop();
        if step.work.is_none() && step.files.is_empty() && step.stash.is_none() {
            journal.undone.push(step.clone());
        } else {
            journal.undone.clear();
        }
        self.write_journal(journal);
        Ok(step.label)
    }

    pub fn redo(&self) -> Result<String> {
        let mut journal = self.journal();
        let step = journal.undone.pop().context("There is nothing to do again")?;
        self.travel(&step.before, &step.after, step.commit)?;
        let label = step.label.clone();
        journal.done.push(step);
        self.write_journal(journal);
        Ok(label)
    }

    /// Moves branches from one spot to another, only if they are still where they were left.
    fn travel(&self, from: &Spot, to: &Spot, commit: bool) -> Result<()> {
        if self.status()?.operation.is_some() {
            bail!("Finish or abort the current operation first");
        }
        let now = self.spot()?;
        let names: std::collections::BTreeSet<&String> = from.branches.keys().chain(to.branches.keys()).filter(|n| from.branches.get(*n) != to.branches.get(*n)).collect();
        if let Some(moved) = names.iter().find(|n| now.branches.get(**n) != from.branches.get(**n)) {
            bail!("{moved} has moved since, so this cannot be taken back safely");
        }
        if (&now.branch, &now.commit) != (&from.branch, &from.commit) && (from.branch != to.branch || from.commit != to.commit) {
            bail!("Something else is checked out now. Go back to {} first.", if from.branch.is_empty() { &from.commit[..8.min(from.commit.len())] } else { &from.branch });
        }
        let elsewhere: Vec<String> = self.worktrees()?.into_iter().filter(|t| t.0 != self.root.canonicalize().unwrap_or(self.root.clone())).map(|t| t.1).collect();
        if let Some(busy) = names.iter().find(|n| elsewhere.contains(n)) {
            bail!("{busy} is checked out in another worktree");
        }
        // The branch that is checked out moves together with the files, and first: it is the one that can refuse.
        let stays = from.branch == to.branch;
        if stays && from.commit != to.commit {
            self.run(&["reset", "-q", if commit { "--mixed" } else { "--keep" }, &to.commit])?;
        }
        let set = |name: &str, hash: &str| self.run(&["update-ref", &format!("refs/heads/{name}"), hash]).map(|_| ());
        for name in names.iter().filter(|n| !(stays && ***n == to.branch)) {
            if let Some(hash) = to.branches.get(*name).filter(|_| **name != now.branch) {
                set(name, hash)?;
            }
        }
        if !stays {
            if to.branch.is_empty() { self.run(&["switch", "-q", "--detach", &to.commit])? } else { self.run(&["switch", "-q", &to.branch])? };
        }
        for name in names {
            match to.branches.get(name) {
                None => { self.run(&["update-ref", "-d", &format!("refs/heads/{name}")])?; }
                Some(hash) if !stays && *name == now.branch => set(name, hash)?,
                _ => {}
            }
        }
        Ok(())
    }
}
