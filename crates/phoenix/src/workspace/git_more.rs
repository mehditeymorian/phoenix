//! Git beyond the everyday commands: undoing them, changing commits that exist, looking ahead, and letting rules or
//! the user's agent settle conflicts.
use super::navigate::{glyph, item};
use super::*;
use crate::history_view::HistoryView;
use crate::merge_view::MergeView;
use crate::picker::fixed;
use phoenix_core::git::{Commit, Repo};
use phoenix_core::pack::Registry;
use phoenix_core::resolve::{self, Answer};
use phoenix_core::rewrite::{Act, Line};
use phoenix_core::run::Config;
use phoenix_core::vcs::Outcome;

fn many(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

/// The answers of an agent, by the number of the conflict: why, and the code.
fn read_answers(text: &str) -> Vec<(usize, String, String)> {
    let mut out = Vec::new();
    let mut parts = text.split("CONFLICT ").skip(1);
    for part in &mut parts {
        let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
        let Ok(number) = digits.parse::<usize>() else { continue };
        let why = part.lines().find_map(|l| l.trim().strip_prefix("WHY:")).unwrap_or_default().trim().to_string();
        let Some(open) = part.find("```") else { continue };
        let Some(start) = part[open..].find('\n').map(|n| open + n + 1) else { continue };
        // The fence that closes is the last one: code may hold others.
        let Some(end) = part[start..].rfind("```").map(|n| start + n) else { continue };
        out.push((number, why, part[start..end].to_string()));
    }
    out
}

impl Workspace {
    // ---------------------------------------------------------------- taking back

    /// Undoes the last git command, or does it again.
    pub fn git_back(&mut self, undo: bool, cx: &mut Context<Self>) {
        let Some(repo) = self.repo_for(if undo { "Undoing" } else { "Redoing" }, cx) else { return };
        self.save_everything(cx);
        let work = cx.background_executor().spawn(async move { if undo { repo.undo() } else { repo.redo() }.map(|label| (label, repo.undoable().1.is_some())) });
        cx.spawn(async move |this, cx| {
            let done = work.await;
            let _ = this.update(cx, |this, cx| {
                match done {
                    Ok((label, again)) if undo && again => this.show_done(format!("Undone: {label}"), false, cx),
                    Ok((label, _)) if undo => this.show_toast(format!("Undone: {label}"), false, cx),
                    Ok((label, _)) => this.show_done(label, true, cx),
                    Err(error) => this.show_toast(format!("{error:#}"), true, cx),
                }
                this.project.update(cx, |p, cx| p.refresh_git(cx));
            });
        })
        .detach();
    }

    // ---------------------------------------------------------------- looking ahead

    /// What merging a branch would bring, in a few words.
    pub(super) fn foresee(repo: &Repo, packs: &Registry, other: &str) -> String {
        let Ok((_, new)) = repo.distance("HEAD", other) else { return String::new() };
        if new == 0 {
            return "nothing new in it".into();
        }
        let new = many(new as usize, "new commit");
        match repo.forecast(Some(packs), "HEAD", other) {
            None => new,
            Some(files) if files.is_empty() => format!("{new}, no conflicts"),
            Some(files) => {
                let easy = files.iter().filter(|f| f.1).count();
                let collide = format!("{new}, conflicts in {}", many(files.len(), "file"));
                match easy { 0 => collide, n if n == files.len() => format!("{collide}, which settle themselves"), 1 => format!("{collide}, 1 settles itself"), n => format!("{collide}, {n} settle themselves") }
            }
        }
    }

    /// The main branch when it has something this one does not.
    pub(super) fn ahead_of_us(repo: &Repo, packs: &Registry) -> Option<(String, String)> {
        let trunk = repo.trunk()?;
        let status = repo.status().ok()?;
        if status.branch == trunk || status.upstream.as_ref() == Some(&trunk) || repo.distance("HEAD", &trunk).ok()?.1 == 0 {
            return None;
        }
        let detail = Self::foresee(repo, packs, &trunk);
        Some((trunk, detail))
    }

    pub fn clean_branches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.repo(cx) else { return };
        let Some(trunk) = repo.trunk() else { return self.show_toast("There is no main branch to compare with".into(), false, cx) };
        let found = repo.finished_branches(&trunk).unwrap_or_default();
        let here = self.project.read(cx).git.branch.clone();
        let found: Vec<_> = found.into_iter().filter(|b| b.0 != here).collect();
        if found.is_empty() {
            return self.show_toast(format!("No branch is finished: each has commits that {trunk} does not"), false, cx);
        }
        let list: String = found.iter().take(14).map(|(name, why)| format!("{name}, {why}\n")).collect();
        let more = found.len().saturating_sub(14);
        let text = format!("These branches are finished:\n\n{list}{}", if more > 0 { format!("and {more} more") } else { String::new() });
        let title = format!("Delete {}?", if found.len() == 1 { "1 branch".into() } else { format!("{} branches", found.len()) });
        self.confirm(&title, text.trim_end(), "Delete", window, cx, move |w, _, cx| {
            let names: Vec<String> = found.iter().map(|b| b.0.clone()).collect();
            let done = if names.len() == 1 { format!("Deleted {}", names[0]) } else { format!("Deleted {} branches", names.len()) };
            w.git_do(done, move |r| names.iter().try_for_each(|n| r.delete_branch(n, true)), cx);
        });
    }

    // ---------------------------------------------------------------- the server

    /// Pushes, and when the server has commits that are not here asks what should happen to them.
    pub fn push_asking(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let git = self.project.read(cx).git.clone();
        if git.behind > 0 && git.upstream.is_some() {
            return self.ask_before_push(git, window, cx);
        }
        let Some(repo) = self.repo_for("Pushing", cx) else { return };
        let work = cx.background_executor().spawn(async move {
            match repo.push() {
                Ok(()) => Ok(None),
                // Someone pushed since we last looked. See what, so the question can say it.
                Err(error) if error.to_string().contains("[rejected]") => repo.fetch().and_then(|_| repo.status()).map(Some),
                Err(error) => Err(error),
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.project.update(cx, |p, cx| p.refresh_git(cx));
                match result {
                    Ok(None) => this.show_toast("Pushed".into(), false, cx),
                    Ok(Some(status)) if status.behind > 0 => this.ask_before_push(status, window, cx),
                    Ok(Some(_)) => this.show_toast("The server did not take it. It may protect this branch.".into(), true, cx),
                    Err(error) => this.show_toast(format!("{error:#}"), true, cx),
                }
            });
        })
        .detach();
    }

    fn ask_before_push(&mut self, git: phoenix_core::git::Status, window: &mut Window, cx: &mut Context<Self>) {
        let Some(upstream) = git.upstream.clone() else { return };
        let theirs = many(git.behind as usize, "commit");
        let name = upstream.clone();
        let items = vec![
            item(glyph("pull"), "Bring them in first", "then push", Self::later(cx, |w, window, cx| w.pull(window, cx))),
            item(glyph("push"), "Replace them with yours…", "after changing commits that were pushed", Self::later(cx, move |w, window, cx| w.push_over(name.clone(), window, cx))),
            item(glyph("compare"), "Look at the difference", "", Self::later(cx, move |w, window, cx| w.compare_revisions(upstream.clone(), Some("HEAD".into()), window, cx))),
        ];
        self.pick(&format!("The server has {theirs} that you do not"), "What should happen to them", vec![], 0, "", 560., fixed(items), window, cx);
    }

    fn push_over(&mut self, upstream: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.repo(cx) else { return };
        let lost = repo.compare(&upstream, Some("HEAD")).map(|c| c.left).unwrap_or_default();
        let list: String = lost.iter().take(8).map(|c| format!("{} {}, {}\n", &c.hash[..7.min(c.hash.len())], c.subject, c.author)).collect();
        let shared = repo.trunk().is_some_and(|t| t == upstream);
        let warning = if shared { "Others work from this branch, and their copies will no longer fit. " } else { "" };
        let text = format!("{warning}If someone pushed since your last fetch, nothing happens. These commits leave {upstream}:\n\n{}", list.trim_end());
        self.confirm("Replace what is on the server?", &text, "Replace", window, cx, |w, _, cx| {
            w.project.update(cx, |p, cx| p.git_command("Pushed over it".into(), |r| r.push_over(), cx)).detach();
        });
    }

    // ---------------------------------------------------------------- changing commits

    /// Menu entries for a commit of the current branch.
    pub(super) fn rewriting_items(&mut self, commit: &Commit, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let Some(repo) = self.project.read(cx).repo.clone() else { return Vec::new() };
        let hash = commit.hash.clone();
        let Ok(commits) = repo.editable(&hash) else { return Vec::new() };
        let mut items = Vec::new();
        let (first, last) = (commit.parents.is_empty(), commits.len() == 1);
        let line = |act: Act| {
            let lines: Vec<Line> = commits.iter().enumerate().map(|(i, c)| Line { hash: c.hash.clone(), act: if i == 0 { act } else { Act::Keep }, message: None }).collect();
            lines
        };
        let at = hash.clone();
        items.push(MenuItem::new("Edit message…", move |w, window, cx| w.edit_history(at.clone(), false, window, cx)));
        if !last {
            let at = hash.clone();
            items.push(MenuItem::new(format!("Edit the {} from here…", many(commits.len(), "commit")), move |w, window, cx| w.edit_history(at.clone(), true, window, cx)));
        }
        if last && !first {
            let at = hash.clone();
            items.push(MenuItem::new("Take this commit apart, keep its changes", move |w, _, cx| {
                let parent = format!("{at}^");
                w.git_do("The commit is changes again", move |r| r.reset(&parent, "--mixed"), cx)
            }));
        }
        if !self.commit.read(cx).chosen(cx).is_empty() {
            let at = hash.clone();
            items.push(MenuItem::new("Add the ticked changes to it", move |w, _, cx| {
                let (at, paths) = (at.clone(), w.commit.read(cx).chosen(cx));
                w.git_run(format!("{} went into the commit", many(paths.len(), "file")), move |r| r.amend_into(&at, &paths, &[]), cx)
            }));
        }
        if !first {
            let (parent, mut lines) = (commit.parents[0].clone(), line(Act::Join));
            if repo.editable(&parent).is_ok() {
                lines.insert(0, Line::keep(parent.clone()));
                items.push(MenuItem::new("Join with the commit before it", move |w, _, cx| {
                    let (parent, mut lines) = (parent.clone(), lines.clone());
                    w.git_run("Joined two commits", move |r| {
                        lines[0].message = Some(format!("{}\n\n{}", r.message(&parent)?, r.message(&lines[1].hash)?));
                        r.rewrite(&parent, &lines)
                    }, cx)
                }));
            }
            let (at, lines, subject) = (hash, line(Act::Drop), commit.subject.clone());
            items.push(MenuItem::new("Drop this commit", move |w, _, cx| {
                let (at, lines) = (at.clone(), lines.clone());
                let done = format!("Dropped \"{subject}\"");
                if last { w.git_do(done, move |r| r.reset(&format!("{at}^"), "--keep"), cx) } else { w.git_run(done, move |r| r.rewrite(&at, &lines), cx) }
            }));
        }
        items
    }

    /// Opens the commits from one on, to change their words, order and number.
    pub fn edit_history(&mut self, from: String, newest: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.repo(cx) else { return };
        let commits = match repo.editable(&from) {
            Ok(commits) => commits,
            Err(error) => return self.show_toast(format!("{error:#}"), true, cx),
        };
        let messages = commits.iter().map(|c| repo.message(&c.hash).unwrap_or_else(|_| c.subject.clone())).collect();
        let published = repo.published(&from);
        let at = if newest { commits.len() - 1 } else { 0 };
        let (branch, weak) = (self.project.read(cx).git.branch.clone(), cx.entity().downgrade());
        self.close_view("history", window, cx);
        let view = cx.new(|cx| HistoryView::new(branch, commits, messages, published, at, weak, window, cx));
        let focus = view.read(cx).focus.clone();
        self.open_view(ViewTab { key: "history".into(), title: "Edit History".into(), icon: "history", path: None, view: view.into(), focus }, window, cx);
    }

    /// Without a commit chosen: everything the server does not have yet, or the last few.
    pub fn edit_recent_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.repo(cx) else { return };
        let ahead = self.project.read(cx).git.ahead as usize;
        let upstream = self.project.read(cx).git.upstream.is_some();
        let count = if ahead > 0 { ahead } else { 5 };
        if ahead == 0 && upstream {
            self.show_toast("Everything is pushed already. These are the last commits.".into(), false, cx);
        }
        // As far back as there are commits without a merge.
        let log = repo.log(&phoenix_core::vcs::LogQuery { limit: count, ..Default::default() }).unwrap_or_default();
        let from = log.iter().take_while(|c| c.parents.len() < 2).last().map(|c| c.hash.clone());
        match from {
            Some(from) => self.edit_history(from, true, window, cx),
            None => self.show_toast("The last commit is a merge, which cannot be edited".into(), false, cx),
        }
    }

    pub fn apply_history(&mut self, from: String, lines: Vec<Line>, window: &mut Window, cx: &mut Context<Self>) {
        self.close_view("history", window, cx);
        self.git_run("Changed the history", move |r| r.rewrite(&from, &lines), cx);
    }

    // ---------------------------------------------------------------- files and lines

    pub fn stash_chosen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = self.commit.read(cx).chosen(cx);
        if paths.is_empty() {
            return self.show_toast("Tick the files to put aside first".into(), false, cx);
        }
        self.prompt(&format!("Stash {}, with a name if you like", many(paths.len(), "ticked file")), "", "Stash", window, cx, move |w, name, _, cx| {
            let paths = paths.clone();
            w.git_do(format!("{} stashed", many(paths.len(), "file")), move |r| r.stash_files(name.trim(), &paths), cx)
        });
    }

    /// What can be done with one file of a commit.
    pub fn commit_file_menu(&mut self, hash: String, path: String, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let (restore, before, open, story) = (path.clone(), path.clone(), path.clone(), path.clone());
        let old = hash.clone();
        let name = path.rsplit('/').next().unwrap_or(&path).to_string();
        let back = move |label: String, revision: String, path: String| {
            let name = name.clone();
            MenuItem::new(label, move |w, _, cx| {
                let (revision, path) = (revision.clone(), path.clone());
                let change = phoenix_core::git::Change { path: path.clone(), kind: phoenix_core::git::ChangeKind::Modified };
                w.git_risk(format!("{name} is as it was"), phoenix_core::undo::Risk::Files(vec![change]), move |r| r.restore_from(&revision, &path).map(|_| Outcome::Done), cx)
            })
        };
        let items = vec![
            MenuItem::new("Open the file", move |w, window, cx| {
                if let Some(full) = w.project.read(cx).repo.as_ref().map(|r| r.root.join(&open)) {
                    w.open_path(&full, None, false, window, cx)
                }
            }),
            MenuItem::new("History of the file", move |w, _, cx| {
                w.log.update(cx, |l, cx| l.show(Some(story.clone()), cx));
                w.show_tool(Tool::Git, cx);
            }),
            MenuItem::separator(),
            back("Bring back the file from this commit".into(), hash, restore),
            back("Bring back the file from before this commit".into(), format!("{old}^"), before),
        ];
        self.show_menu(at, items, window, cx);
    }

    /// Which commits made the selected lines what they are.
    pub fn line_history(&mut self, cx: &mut Context<Self>) {
        let (Some(repo), Some(path), Some(editor)) = (self.repo(cx), self.relative_to_repo(cx), self.active_editor()) else { return };
        let (text, from, to) = {
            let e = editor.read(cx);
            let buffer = e.buffer.read(cx);
            let range = e.selections.last().map(|s| s.range()).unwrap_or_default();
            // A selection that ends at the start of a line does not mean that line.
            let end = if range.end > range.start && buffer.position(range.end).column == 0 { range.end - 1 } else { range.end };
            (buffer.text().to_string(), buffer.position(range.start).line, buffer.position(end).line)
        };
        let name = path.rsplit('/').next().unwrap_or(&path).to_string();
        let title = if from == to { format!("Line {} of {name}", from + 1) } else { format!("Lines {} to {} of {name}", from + 1, to + 1) };
        let repo = repo.with(self.begin("Reading the history of the lines", cx));
        let work = cx.background_executor().spawn(async move {
            // Git knows the lines of the last commit, so what was typed above since then is taken off.
            let head = repo.text_at("HEAD", &path).unwrap_or_default().replace("\r\n", "\n");
            let place = |line: u32| {
                let mut shift = 0i64;
                for h in phoenix_core::git::diff(&head, &text) {
                    if h.new.contains(&line) {
                        return h.old.start;
                    }
                    if h.new.start <= line {
                        shift += h.old.len() as i64 - h.new.len() as i64;
                    }
                }
                (line as i64 + shift).max(0) as u32
            };
            repo.line_history(&path, place(from)..place(to) + 1)
        });
        cx.spawn(async move |this, cx| {
            let found = work.await;
            let _ = this.update(cx, |this, cx| match found {
                Ok(commits) => {
                    this.log.update(cx, |l, cx| l.show_list(title, commits, cx));
                    this.show_tool(Tool::Git, cx);
                }
                Err(error) => this.show_toast(format!("{error:#}"), true, cx),
            });
        })
        .detach();
    }

    pub fn apply_patch(&mut self, cx: &mut Context<Self>) {
        let patch = cx.read_clipboard(ClipboardKind::Standard).and_then(|c| c.text()).unwrap_or_default();
        if !patch.contains("\n+++ ") && !patch.contains("\nrename ") && !patch.starts_with("--- ") {
            return self.show_toast("Copy a patch first, such as the output of git diff".into(), false, cx);
        }
        self.git_do("Patch applied. It is not committed yet.", move |r| match r.apply_patch(&patch)? { Outcome::Done => Ok(()), Outcome::Conflicts => anyhow::bail!("Parts of the patch collide with the files. They are marked in the Commit window.") }, cx);
    }

    pub(super) fn drop_worktree(&mut self, path: PathBuf, branch: String, window: &mut Window, cx: &mut Context<Self>) {
        let text = format!("The folder {} goes away. The branch {branch} and its commits stay. Git refuses when something in it is not committed.", crate::projects::short_path(&path));
        self.confirm("Remove worktree?", &text, "Remove", window, cx, move |w, _, cx| {
            let path = path.clone();
            w.git_do("Worktree removed", move |r| r.remove_worktree(&path), cx)
        });
    }

    // ---------------------------------------------------------------- conflicts

    /// Settles every file that has only one answer. The others stay as they are.
    pub fn resolve_known(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.repo_for("Settling conflicts", cx) else { return };
        let packs = self.project.read(cx).packs.clone();
        self.save_everything(cx);
        let work = cx.background_executor().spawn(async move { repo.resolve_known(Some(&packs), false, true) });
        cx.spawn(async move |this, cx| {
            let done = work.await;
            let _ = this.update(cx, |this, cx| {
                match done {
                    Ok(reports) => {
                        let settled: Vec<_> = reports.iter().filter(|r| r.left == 0).collect();
                        let left = reports.len() - settled.len();
                        let text = match (settled.len(), left) {
                            (0, 0) => "There are no conflicts".to_string(),
                            (0, _) => "None of these has only one answer. Open a file to see what can be said about it.".into(),
                            (n, 0) => format!("{} settled. Look them over, then continue.", many(n, "file")),
                            (n, left) => format!("{} settled, {left} left for you", many(n, "file")),
                        };
                        this.commit.update(cx, |c, _| c.settled.extend(settled.iter().map(|r| (r.path.clone(), r.reasons.clone()))));
                        this.show_toast(text, false, cx);
                    }
                    Err(error) => this.show_toast(format!("{error:#}"), true, cx),
                }
                this.project.update(cx, |p, cx| p.refresh_git(cx));
            });
        })
        .detach();
    }

    pub fn accept_file(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.close_view(&format!("merge:{path}"), window, cx);
        self.git_do("Taken as it is on disk", move |r| r.accept_file(&path), cx);
    }

    /// Takes one side of a file that a tool writes, and lets the tool write it again.
    pub fn regenerate(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(command), Some(repo)) = (resolve::generated(&path), self.repo(cx)) else { return };
        let folder = repo.root.join(&path).parent().unwrap_or(&repo.root).to_path_buf();
        let text = format!("{} is written by a tool, so merging it by hand is not worth it. Resolve the file it is made from first. Then this takes your side and runs:\n\n{command}", path.rsplit('/').next().unwrap_or(&path));
        self.confirm("Write it again?", &text, "Run", window, cx, move |w, window, cx| {
            if let Err(error) = repo.take_side(&path, true) {
                return w.show_toast(format!("{error:#}"), true, cx);
            }
            let config = Config { name: format!("Write {path}"), kind: "task".into(), command: command.into(), cwd: folder.clone(), pack: String::new(), file: None, symbol: String::new() };
            let path = path.clone();
            w.run_and_then(config, window, cx, move |w, ok, _, cx| {
                let path = path.clone();
                if ok { w.git_do(format!("{path} is written again"), move |r| r.accept_file(&path), cx) } else { w.unresolve(path, cx) }
            });
        });
    }

    pub fn has_agent(&self, cx: &App) -> bool {
        self.agent.read(cx).chosen().is_some()
    }

    /// Asks the user's agent about the conflicts no rule can answer. What it says is shown, never used by itself.
    pub fn ask_about_conflicts(&mut self, view: Entity<MergeView>, cx: &mut Context<Self>) {
        let (asked, about) = view.read(cx).questions(cx);
        if asked.is_empty() {
            return self.show_toast("There is nothing left to ask about".into(), false, cx);
        }
        let prompt = format!(
            "Two branches changed the same lines. For each conflict below write what should stand there so that the intent of both sides is kept. If the two cannot both stand, choose the one that fits the rest of the file and say so.\n\nAnswer for every conflict in exactly this form and write nothing else:\n\nCONFLICT 1\nWHY: one plain sentence about what you did and why\n```\nthe lines that replace the conflict, with their indentation, without markers\n```\n\n{about}"
        );
        let packs = self.project.read(cx).packs.clone();
        self.ask_quietly(&format!("is reading {}", many(asked.len(), "conflict")), prompt, cx, move |w, answer, cx| {
            let found = read_answers(&answer);
            if found.is_empty() {
                return w.show_toast("The agent did not answer in a form that can be used".into(), true, cx);
            }
            let count = found.len();
            view.update(cx, |v, cx| {
                for (number, why, code) in found {
                    let Some(part) = number.checked_sub(1).and_then(|n| asked.get(n)) else { continue };
                    v.suggest(*part, Answer { text: code, why, sure: false }, &packs, cx);
                }
            });
            w.show_toast(format!("{} from the agent. Nothing is changed until you use one.", many(count, "answer")), false, cx);
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_what_an_agent_answers() {
        let text = "Sure!\nCONFLICT 1\nWHY: Both limits are kept.\n```go\na := 1\nb := 2\n```\n\nCONFLICT 2\nWHY: Gone on both.\n```\n```\nCONFLICT x\n";
        assert_eq!(super::read_answers(text), [(1, "Both limits are kept.".to_string(), "a := 1\nb := 2\n".to_string()), (2, "Gone on both.".into(), String::new())]);
    }
}
