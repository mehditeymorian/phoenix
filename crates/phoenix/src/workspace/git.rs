//! Git commands: branches, comparing, stashes, and working through conflicts.
use super::navigate::{glyph, item};
use super::*;
use crate::merge_view::MergeView;
use crate::picker::{Item, fixed};
use phoenix_core::undo::Risk;
use phoenix_core::vcs::{LogQuery, Outcome};

impl Workspace {
    pub(super) fn repo(&mut self, cx: &mut Context<Self>) -> Option<phoenix_core::git::Repo> {
        let repo = self.project.read(cx).repo.clone();
        if repo.is_none() {
            self.show_toast("This folder is not a git repository".into(), false, cx);
        }
        repo
    }

    /// The same for work that shows in the status bar while it runs.
    pub(super) fn repo_for(&mut self, title: &str, cx: &mut Context<Self>) -> Option<phoenix_core::git::Repo> {
        let repo = self.repo(cx)?;
        Some(repo.with(self.begin(title, cx)))
    }

    pub(super) fn begin(&mut self, title: &str, cx: &mut Context<Self>) -> phoenix_core::progress::Progress {
        self.project.update(cx, |p, cx| p.begin(title, cx))
    }

    /// Runs a command that may stop at conflicts. Open files are saved first, so git sees them.
    pub(super) fn git_run(&mut self, done: impl Into<String>, work: impl FnOnce(&phoenix_core::git::Repo) -> anyhow::Result<Outcome> + Send + 'static, cx: &mut Context<Self>) {
        self.git_risk(done, Risk::None, work, cx);
    }

    /// The same for a command that can lose more than the place of a branch.
    pub(super) fn git_risk(&mut self, done: impl Into<String>, risk: Risk, work: impl FnOnce(&phoenix_core::git::Repo) -> anyhow::Result<Outcome> + Send + 'static, cx: &mut Context<Self>) {
        self.save_everything(cx);
        self.project.update(cx, |p, cx| p.git_operation(done.into(), risk, work, cx)).detach();
    }

    pub(super) fn git_do(&mut self, done: impl Into<String>, work: impl FnOnce(&phoenix_core::git::Repo) -> anyhow::Result<()> + Send + 'static, cx: &mut Context<Self>) {
        self.git_run(done, move |repo| work(repo).map(|_| Outcome::Done), cx);
    }

    // ---------------------------------------------------------------- branches

    /// Asks for a branch, then hands it over.
    pub(super) fn choose_branch(&mut self, title: &str, window: &mut Window, cx: &mut Context<Self>, act: impl Fn(&mut Self, String, &mut Window, &mut Context<Self>) + 'static) {
        let Some(repo) = self.repo(cx) else { return };
        let list = cx.background_executor().spawn(async move { repo.branches().unwrap_or_default() });
        let (title, act) = (title.to_string(), Rc::new(act));
        cx.spawn_in(window, async move |this, cx| {
            let branches = list.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let items = branches.into_iter().filter(|b| !b.1).map(|(name, _)| {
                    let (branch, act) = (name.clone(), act.clone());
                    Item { mono: true, ..item(glyph("branch"), name, "", Self::later(cx, move |w, window, cx| act(w, branch.clone(), window, cx))) }
                });
                let items = items.collect();
                this.pick(&title, "Filter branches", vec![], 0, "", 520., fixed(items), window, cx);
            });
        })
        .detach();
    }

    pub fn branches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.repo(cx) else { return };
        let packs = self.project.read(cx).packs.clone();
        let list = cx.background_executor().spawn(async move { (repo.branches().unwrap_or_default(), repo.undoable().0.map(|s| s.label), Self::ahead_of_us(&repo, &packs)) });
        cx.spawn_in(window, async move |this, cx| {
            let (branches, last, trunk) = list.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let git = this.project.read(cx).git.clone();
                let sync = match (git.ahead, git.behind) {
                    (0, 0) => String::new(),
                    (up, 0) => format!("{up} to push"),
                    (0, down) => format!("{down} to pull"),
                    (up, down) => format!("{up} to push, {down} to pull"),
                };
                let mut items = vec![
                    item(glyph("pull"), "Update project", "git pull", Self::later(cx, |w, window, cx| w.pull(window, cx))),
                    item(glyph("push"), "Push", sync, Self::later(cx, |w, window, cx| w.push_asking(window, cx))),
                    item(glyph("plus"), "New branch…", "", Self::later(cx, |w, window, cx| w.new_branch(None, window, cx))),
                    item(glyph("stash"), "Stash changes…", "", Self::later(cx, |w, window, cx| w.stash(window, cx))),
                ];
                if let Some(last) = last {
                    items.push(item(glyph("rollback"), format!("Undo: {last}"), "", Self::later(cx, |w, _, cx| w.git_back(true, cx))));
                }
                if let Some((name, detail)) = trunk {
                    items.insert(0, item(glyph("merge"), format!("Bring in {name}…"), detail, Self::later(cx, move |w, window, cx| w.branch_menu(name.clone(), false, window, cx))));
                }
                items.extend(branches.into_iter().map(|(name, current)| {
                    let branch = name.clone();
                    let base = item(glyph(if current { "check" } else { "branch" }), name, if current { "current" } else { "" }, Self::later(cx, move |w, window, cx| w.branch_menu(branch.clone(), current, window, cx)));
                    Item { mono: true, ..base }
                }));
                this.pick("Git Branches", "Filter", vec![], 0, "", 520., fixed(items), window, cx);
            });
        })
        .detach();
    }

    /// What can be done with one branch. Looks first whether bringing it in would collide.
    pub(super) fn branch_menu(&mut self, name: String, current: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.repo(cx).filter(|_| !current) else { return self.show_branch_menu(name, current, String::new(), window, cx) };
        let (packs, other) = (self.project.read(cx).packs.clone(), name.clone());
        let look = cx.background_executor().spawn(async move { Self::foresee(&repo, &packs, &other) });
        let limit = cx.background_executor().timer(Duration::from_millis(1500));
        cx.spawn_in(window, async move |this, cx| {
            // A menu that waits is worse than one that knows less.
            let found = match futures::future::select(Box::pin(look), Box::pin(limit)).await {
                futures::future::Either::Left((found, _)) => found,
                _ => String::new(),
            };
            let _ = this.update_in(cx, |this, window, cx| this.show_branch_menu(name, current, found, window, cx));
        })
        .detach();
    }

    fn show_branch_menu(&mut self, name: String, current: bool, found: String, window: &mut Window, cx: &mut Context<Self>) {
        let here = self.project.read(cx).git.branch.clone();
        let remote = name.contains('/') && name.starts_with("origin/");
        let mut items = Vec::new();
        let mut add = |icon: &'static str, label: String, detail: &str, act: Box<dyn Fn(&mut Self, String, &mut Window, &mut Context<Self>)>| {
            let name = name.clone();
            items.push(item(glyph(icon), label, detail, Self::later(cx, move |w, window, cx| act(w, name.clone(), window, cx))));
        };
        if !current {
            add("check", "Checkout".into(), "", Box::new(|w, name, _, cx| w.git_do(format!("Now on {name}"), move |r| r.checkout(&name), cx)));
            let into = here.clone();
            add("merge", format!("Merge into {here}"), &found, Box::new(move |w, name, _, cx| w.git_run(format!("Merged {name} into {into}"), move |r| r.merge(&name), cx)));
            let mine = here.clone();
            add("commit", format!("Rebase {here} onto it"), "puts your commits after its own", Box::new(move |w, name, _, cx| w.git_run(format!("Rebased {mine} onto {name}"), move |r| r.rebase(&name), cx)));
            let mine = here.clone();
            add("compare", format!("Compare with {here}"), "commits and files", Box::new(move |w, name, window, cx| w.compare_revisions(name, Some(mine.clone()), window, cx)));
            add("compare", "Compare with files on disk".into(), "", Box::new(|w, name, window, cx| w.compare_revisions(name, None, window, cx)));
        }
        add("plus", "New branch from it…".into(), "", Box::new(|w, name, window, cx| w.new_branch(Some(name), window, cx)));
        if !remote {
            add("keyboard", "Rename…".into(), "", Box::new(|w, name, window, cx| {
                w.prompt("Rename branch", &name.clone(), "Rename", window, cx, move |w, new, _, cx| {
                    let (old, new) = (name.clone(), new.trim().to_string());
                    if !new.is_empty() && new != old {
                        w.git_do(format!("Renamed to {new}"), move |r| r.rename_branch(&old, &new), cx);
                    }
                })
            }));
            if !current {
                add("close", "Delete…".into(), "", Box::new(|w, name, window, cx| {
                    let text = format!("Delete the branch {name}? Undo brings it back, also when it has commits that are nowhere else.");
                    w.confirm("Delete branch", &text, "Delete", window, cx, move |w, _, cx| {
                        let name = name.clone();
                        w.git_do(format!("Deleted {name}"), move |r| r.delete_branch(&name, true), cx);
                    })
                }));
            }
        }
        self.pick(&name, "Filter", vec![], 0, "", 620., fixed(items), window, cx);
    }

    fn new_branch(&mut self, from: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt("New branch", "", "Create", window, cx, move |w, name, _, cx| {
            let (name, from) = (name.trim().replace(' ', "-"), from.clone());
            if !name.is_empty() {
                w.git_do(format!("Now on {name}"), move |r| from.map_or_else(|| r.create_branch(&name), |f| r.branch_at(&name, &f)), cx);
            }
        });
    }

    pub fn merge_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let here = self.project.read(cx).git.branch.clone();
        self.choose_branch(&format!("Merge into {here}"), window, cx, |w, name, _, cx| w.git_run(format!("Merged {name}"), move |r| r.merge(&name), cx));
    }

    pub fn rebase_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let here = self.project.read(cx).git.branch.clone();
        self.choose_branch(&format!("Rebase {here} onto"), window, cx, |w, name, _, cx| w.git_run(format!("Rebased onto {name}"), move |r| r.rebase(&name), cx));
    }

    pub fn fetch(&mut self, cx: &mut Context<Self>) {
        self.git_do("Fetched", |r| r.fetch(), cx);
    }

    /// Fast-forwards when it can. When both sides have commits, the user picks how to join them.
    pub fn pull(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.repo_for("Pulling", cx) else { return };
        self.save_everything(cx);
        let work = cx.background_executor().spawn(async move {
            repo.fetch()?;
            let status = repo.status()?;
            if status.ahead > 0 && status.behind > 0 {
                return anyhow::Ok(Some((status.ahead, status.behind)));
            }
            repo.pull("--ff-only").map(|_| None)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.project.update(cx, |p, cx| p.refresh_git(cx));
                match result {
                    Ok(None) => this.show_toast("Up to date".into(), false, cx),
                    Err(error) => this.show_toast(format!("{error:#}"), true, cx),
                    Ok(Some((ahead, behind))) => {
                        let items = vec![
                            item(glyph("merge"), "Merge", "keeps both histories, adds a merge commit", Self::later(cx, |w, _, cx| w.git_run("Merged", |r| r.pull("--no-rebase"), cx))),
                            item(glyph("commit"), "Rebase", "puts your commits after theirs", Self::later(cx, |w, _, cx| w.git_run("Rebased", |r| r.pull("--rebase"), cx))),
                        ];
                        this.pick(&format!("You have {ahead} and they have {behind} new"), "How to join them", vec![], 0, "", 520., fixed(items), window, cx);
                    }
                }
            });
        })
        .detach();
    }

    // ---------------------------------------------------------------- stashes

    pub fn stash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt("Stash all changes, with a name if you like", "", "Stash", window, cx, |w, message, _, cx| w.git_do("Changes stashed", move |r| r.stash(message.trim()), cx));
    }

    pub fn unstash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.repo(cx) else { return };
        let stashes = repo.stashes().unwrap_or_default();
        if stashes.is_empty() {
            return self.show_toast("There are no stashes".into(), false, cx);
        }
        let items = stashes.into_iter().map(|s| {
            let detail = s.when.clone();
            item(glyph("stash"), s.message.clone(), detail, Self::later(cx, move |w, window, cx| {
                let (pop, apply, drop, look) = (s.name.clone(), s.name.clone(), s.name.clone(), s.name.clone());
                let items = vec![
                    item(glyph("take-left"), "Apply and remove", "", Self::later(cx, move |w, _, cx| { let n = pop.clone(); w.git_run("Stash applied", move |r| r.unstash(&n, true), cx) })),
                    item(glyph("take-left"), "Apply and keep", "", Self::later(cx, move |w, _, cx| { let n = apply.clone(); w.git_run("Stash applied", move |r| r.unstash(&n, false), cx) })),
                    item(glyph("compare"), "Show what is in it", "", Self::later(cx, move |w, window, cx| w.compare_revisions(format!("{look}^"), Some(look.clone()), window, cx))),
                    item(glyph("close"), "Delete", "", Self::later(cx, move |w, window, cx| {
                        let n = drop.clone();
                        w.confirm("Delete stash", "The changes in it go away with it.", "Delete", window, cx, move |w, _, cx| { let n = n.clone(); w.git_risk("Stash deleted", Risk::Stash(n.clone()), move |r| r.drop_stash(&n).map(|_| Outcome::Done), cx) })
                    })),
                ];
                w.pick(&s.message, "", vec![], 0, "", 440., fixed(items), window, cx);
            }))
        });
        let items = items.collect();
        self.pick("Stashes", "Filter", vec![], 0, "", 560., fixed(items), window, cx);
    }

    // ---------------------------------------------------------------- conflicts

    /// Opens the merge view for one file, or says why it needs a different answer.
    pub fn open_merge(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.repo(cx) else { return };
        let git = self.project.read(cx).git.clone();
        let (reader, wanted, packs) = (repo.clone(), path.to_string(), self.project.read(cx).packs.clone());
        let work = cx.background_executor().spawn(async move {
            let texts = reader.conflict_texts(&wanted)?;
            let [base, ours, theirs] = texts.clone().map(|t| t.replace("\r\n", "\n"));
            let answers = phoenix_core::resolve::answers(Some(&packs), wanted.as_ref(), &base, &ours, &theirs);
            anyhow::Ok((texts, reader.conflict_history(&wanted), answers))
        });
        let path = path.to_string();
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let (texts, history, answers) = match result {
                    Ok(found) => found,
                    Err(error) => return this.show_toast(format!("{path}: {error:#}"), true, cx),
                };
                let names = git.operation.map_or(["your files".to_string(), "the stash".to_string()], |o| [o.ours, o.theirs]);
                let (project, weak) = (this.project.clone(), cx.entity().downgrade());
                let full = repo.root.join(&path);
                let name = path.rsplit('/').next().unwrap_or(&path).to_string();
                let key = format!("merge:{path}");
                let view = cx.new(|cx| MergeView::new(path, repo, texts, answers, names, history, &project, weak, window, cx));
                let focus = view.focus_handle(cx);
                this.close_view(&key, window, cx);
                this.open_view(ViewTab { key, title: name.into(), icon: "merge", path: Some(full), view: view.into(), focus }, window, cx);
            });
        })
        .detach();
    }

    pub fn next_conflict(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let next = self.project.read(cx).git.conflicts.iter().find(|c| !c.resolved && c.mergeable()).map(|c| c.path.clone());
        if let Some(path) = &next {
            self.open_merge(path, window, cx);
        }
        next.is_some()
    }

    /// Called by the merge view once a file is written and marked resolved.
    pub fn conflict_finished(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.close_view(&format!("merge:{path}"), window, cx);
        let path = path.to_string();
        self.project.update(cx, |p, cx| {
            if let Some(c) = p.git.conflicts.iter_mut().find(|c| c.path == path) {
                c.resolved = true;
            }
            p.refresh_git(cx);
            cx.notify();
        });
        self.show_tool(Tool::Commit, cx);
        if !self.next_conflict(window, cx) {
            let left = self.project.read(cx).git.conflicts.iter().filter(|c| !c.resolved).count();
            let text = if left == 0 { "Every conflict is resolved. Continue when you are ready." } else { "The files left need one side or the other. Choose in the Commit window." };
            self.show_toast(text.into(), false, cx);
        }
    }

    pub fn take_side(&mut self, path: String, ours: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.close_view(&format!("merge:{path}"), window, cx);
        let done = format!("Took {} for {}", if ours { "yours" } else { "theirs" }, path.rsplit('/').next().unwrap_or(&path));
        self.git_do(done, move |r| r.take_side(&path, ours), cx);
    }

    pub fn unresolve(&mut self, path: String, cx: &mut Context<Self>) {
        self.git_do("The conflict is back", move |r| r.unresolve(&path), cx);
    }

    pub fn continue_operation(&mut self, cx: &mut Context<Self>) {
        self.git_run("Done", |r| r.continue_operation(), cx);
    }

    pub fn skip_commit(&mut self, cx: &mut Context<Self>) {
        self.git_run("Skipped", |r| r.skip_commit(), cx);
    }

    pub fn abort_operation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(operation) = self.project.read(cx).git.operation.clone() else { return };
        let text = format!("{}.\n\nEverything goes back to how it was before. Conflicts you resolved in this operation are lost.", operation.title());
        self.confirm("Abort", &text, "Abort", window, cx, |w, window, cx| {
            for path in w.project.read(cx).git.conflicts.iter().map(|c| c.path.clone()).collect::<Vec<_>>() {
                w.close_view(&format!("merge:{path}"), window, cx);
            }
            w.git_do("Back to how it was", |r| r.abort_operation(), cx)
        });
    }

    // ---------------------------------------------------------------- comparing

    #[allow(clippy::too_many_arguments)]
    pub(super) fn show_texts(&mut self, title: String, full: PathBuf, old: String, new: String, live: Option<Entity<crate::buffer::Buffer>>, committing: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let project = self.project.clone();
        let view = cx.new(|cx| {
            let mut view = DiffView::new(title, full, old, new, live, &project, cx);
            if let Some(path) = committing {
                view.follow_commits(path, cx);
            }
            view
        });
        self.open_diff(view, window, cx);
    }

    fn diff_live(&mut self, revision: &str, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.project.read(cx).repo.clone() else { return };
        let full = repo.root.join(path);
        let old = repo.text_at(revision, path).unwrap_or_default().replace("\r\n", "\n");
        let live = if full.exists() { self.project.update(cx, |p, cx| p.open_buffer(&full, cx)).ok() } else { None };
        let new = live.as_ref().map(|b| b.read(cx).text().to_string()).unwrap_or_default();
        let name = path.rsplit('/').next().unwrap_or(path).to_string();
        let committing = (revision == "HEAD" && live.is_some() && !old.is_empty()).then(|| path.to_string());
        self.show_texts(name, full, old, new, live, committing, window, cx);
    }

    pub fn diff_with_head(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.diff_live("HEAD", path, window, cx);
    }

    pub fn diff_since(&mut self, snapshot: &str, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.diff_live(snapshot, path, window, cx);
    }

    /// One file between two revisions; without `to`, against the file on disk, which stays editable.
    pub fn diff_revisions(&mut self, from: &str, to: Option<&str>, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(to) = to else { return self.diff_live(from, path, window, cx) };
        let Some(repo) = self.project.read(cx).repo.clone() else { return };
        let text = |revision: &str| repo.text_at(revision, path).unwrap_or_default().replace("\r\n", "\n");
        let short = if to.len() == 40 { &to[..8] } else { to };
        let name = format!("{} at {short}", path.rsplit('/').next().unwrap_or(path));
        self.show_texts(name, repo.root.join(path), text(from), text(to), None, None, window, cx);
    }

    /// Lists the commits and files that separate two revisions, in the Git window.
    pub fn compare_revisions(&mut self, from: String, to: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.log.update(cx, |l, cx| l.compare(from, to, cx));
        self.show_tool(Tool::Git, cx);
        let _ = window;
    }

    pub fn compare_with_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.relative_to_repo(cx);
        self.choose_branch(if path.is_some() { "Compare this file with" } else { "Compare with" }, window, cx, move |w, name, window, cx| match &path {
            Some(path) => w.diff_live(&name, path, window, cx),
            None => w.compare_revisions(name, None, window, cx),
        });
    }

    pub fn compare_with_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(editor), Some(clip)) = (self.active_editor(), cx.read_clipboard(ClipboardKind::Standard).and_then(|c| c.text())) else {
            return self.show_toast("Copy some text and open a file first".into(), false, cx);
        };
        let path = self.active_path(cx).unwrap_or_default();
        let selection = editor.read(cx).selected_text(cx);
        // A selection is compared on its own; otherwise the whole file is, and stays editable.
        let (new, live) = if selection.is_empty() { (editor.read(cx).text(cx), Some(editor.read(cx).buffer.clone())) } else { (selection, None) };
        self.show_texts("Clipboard and file".into(), path, clip.replace("\r\n", "\n"), new, live, None, window, cx);
    }

    pub fn compare_with_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(editor), Some(path)) = (self.active_editor(), self.active_path(cx)) else { return };
        let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Compare".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(chosen))) = paths.await else { return };
            let _ = this.update_in(cx, |this, window, cx| match std::fs::read_to_string(&chosen[0]) {
                Ok(old) => {
                    let title = format!("{} and {}", chosen[0].file_name().unwrap_or_default().to_string_lossy(), path.file_name().unwrap_or_default().to_string_lossy());
                    let buffer = editor.read(cx).buffer.clone();
                    let new = buffer.read(cx).text().to_string();
                    this.show_texts(title, path, old.replace("\r\n", "\n"), new, Some(buffer), None, window, cx);
                }
                Err(error) => this.show_toast(format!("Cannot read it: {error}"), true, cx),
            });
        })
        .detach();
    }

    // ---------------------------------------------------------------- history

    /// What can be done with one commit, from the log.
    pub fn commit_menu(&mut self, commit: phoenix_core::git::Commit, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let own = self.rewriting_items(&commit, cx);
        let hash = commit.hash.clone();
        let short = hash[..8.min(hash.len())].to_string();
        let branch = self.project.read(cx).git.branch.clone();
        let mut items = Vec::new();
        let mut add = |label: String, act: Box<dyn Fn(&mut Self, String, &mut Window, &mut Context<Self>)>| {
            let hash = hash.clone();
            items.push(MenuItem::new(label, move |w, window, cx| act(w, hash.clone(), window, cx)));
        };
        add("Copy hash".into(), Box::new(|_, hash, _, cx| cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(hash))));
        add("Copy as a patch".into(), Box::new(|w, hash, _, cx| {
            let Some(repo) = w.project.read(cx).repo.clone() else { return };
            match repo.patch_of(&hash) {
                Ok(patch) => {
                    cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(patch));
                    w.show_toast("Copied. Apply Patch from Clipboard puts it into another project.".into(), false, cx)
                }
                Err(error) => w.show_toast(format!("{error:#}"), true, cx),
            }
        }));
        add("Compare with files on disk".into(), Box::new(|w, hash, window, cx| w.compare_revisions(hash, None, window, cx)));
        add(format!("Cherry-pick onto {branch}"), Box::new(|w, hash, _, cx| w.git_run("Cherry-picked", move |r| r.cherry_pick(&hash), cx)));
        add("Revert with a new commit".into(), Box::new(|w, hash, _, cx| w.git_run("Reverted", move |r| r.revert(&hash), cx)));
        add("New branch here…".into(), Box::new(|w, hash, window, cx| w.new_branch(Some(hash), window, cx)));
        add("New tag here…".into(), Box::new(|w, hash, window, cx| {
            w.prompt("New tag", "", "Create", window, cx, move |w, name, _, cx| {
                let (name, hash) = (name.trim().to_string(), hash.clone());
                w.git_do(format!("Tagged {name}"), move |r| r.tag(&name, &hash), cx)
            })
        }));
        add("Checkout this commit".into(), Box::new(|w, hash, _, cx| w.git_do("Looking at an old commit. Check out a branch to return.", move |r| r.checkout_commit(&hash), cx)));
        items.push(MenuItem::separator());
        let mut reset = |label: String, mode: &'static str, text: String| {
            let hash = hash.clone();
            items.push(MenuItem::new(label, move |w, window, cx| {
                let hash = hash.clone();
                w.confirm("Reset branch", &text, "Reset", window, cx, move |w, _, cx| {
                    let hash = hash.clone();
                    let risk = if mode == "--hard" { Risk::Work } else { Risk::None };
                    w.git_risk("Branch moved", risk, move |r| r.reset(&hash, mode).map(|_| Outcome::Done), cx)
                })
            }));
        };
        reset(format!("Move {branch} here, keep changes…"), "--mixed", format!("{branch} will point at {short}. The files on disk stay as they are."));
        reset(format!("Move {branch} here, discard changes…"), "--hard", format!("{branch} will point at {short} and the files on disk will match it. Uncommitted work goes away; Undo brings it back."));
        if !own.is_empty() {
            items.push(MenuItem::separator());
            items.extend(own);
        }
        self.show_menu(at, items, window, cx);
    }

    /// Commits reachable from the current branch, for choosing a revision of the open file.
    pub fn compare_with_revision(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(repo), Some(path)) = (self.repo(cx), self.relative_to_repo(cx)) else { return };
        let commits = repo.log(&LogQuery { limit: 200, path: Some(path.clone()), ..Default::default() }).unwrap_or_default();
        let items = commits.into_iter().map(|c| {
            let (path, hash) = (path.clone(), c.hash.clone());
            item(glyph("commit"), c.subject, format!("{}, {}", c.author, c.when), Self::later(cx, move |w, window, cx| w.diff_live(&hash, &path, window, cx)))
        });
        let items = items.collect();
        self.pick("Compare with a revision", "Filter", vec![], 0, "", 640., fixed(items), window, cx);
    }

    pub(super) fn relative_to_repo(&self, cx: &App) -> Option<String> {
        let repo = self.project.read(cx).repo.clone()?;
        Some(self.active_path(cx)?.strip_prefix(&repo.root).ok()?.to_string_lossy().to_string())
    }

    pub fn show_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.relative_to_repo(cx) {
            self.diff_with_head(&path, window, cx);
        }
    }

    pub fn file_history(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = self.relative_to_repo(cx) {
            self.log.update(cx, |l, cx| l.show(Some(path), cx));
            self.show_tool(Tool::Git, cx);
        }
    }

    pub fn annotate(&mut self, cx: &mut Context<Self>) {
        let (Some(editor), Some(repo), Some(path)) = (self.active_editor(), self.project.read(cx).repo.clone(), self.active_path(cx)) else { return };
        if editor.read(cx).blame.is_some() {
            return editor.update(cx, |e, cx| {
                e.blame = None;
                cx.notify();
            });
        }
        let repo = repo.with(self.begin("Reading who changed what", cx));
        let work = cx.background_executor().spawn(async move { repo.blame(&path) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(lines) => editor.update(cx, |e, cx| {
                    e.blame = Some(lines);
                    cx.notify();
                }),
                Err(error) => this.show_toast(format!("{error:#}"), true, cx),
            });
        })
        .detach();
    }
}
