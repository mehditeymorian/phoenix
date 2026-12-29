//! Going from one project to another.
use super::*;
use crate::projects::{self, ProjectsEvent, ProjectsView};

impl Workspace {
    pub fn show_projects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.project.read(cx).root.clone();
        // This window is busy with us and cannot be asked through its handle.
        let here = self.shell.as_ref().and_then(|s| s.upgrade()).map(|s| s.read(cx).rooms.iter().filter_map(|r| r.root.clone()).collect::<Vec<_>>()).unwrap_or_default();
        let open = crate::shell::open_roots(cx).into_iter().chain(here).chain(current.clone()).collect();
        let view = cx.new(|cx| ProjectsView::new(current, open, window, cx));
        let subscription = cx.subscribe_in(&view, window, |this, _, event, window, cx| {
            this.dismiss(window, cx);
            match event {
                ProjectsEvent::Close => {}
                ProjectsEvent::Open(path, own_window) => this.switch_to(path.clone(), *own_window, window, cx),
                ProjectsEvent::Browse => this.browse_project(window, cx),
                ProjectsEvent::Clone => this.clone_project(window, cx),
                ProjectsEvent::New => this.new_project(window, cx),
            }
        });
        let focus = view.read(cx).focus.clone();
        self.set_overlay(Overlay::Projects(view), focus, vec![subscription], window, cx);
    }

    /// As another tab of this window, unless asked otherwise. A project that is open already comes to the front.
    pub fn switch_to(&mut self, path: PathBuf, own_window: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.save_everything(cx);
        self.save_session(cx);
        cx.defer(move |cx| crate::shell::go_to(path, own_window, Vec::new(), cx));
    }

    /// Runs something on this window's row of projects, once this workspace is no longer busy.
    pub fn with_shell(&self, window: &mut Window, cx: &mut Context<Self>, act: impl FnOnce(&mut crate::shell::Shell, &mut Window, &mut Context<crate::shell::Shell>) + 'static) {
        let Some(shell) = self.shell.clone() else { return };
        window.defer(cx, move |window, cx| {
            let _ = shell.update(cx, |s, cx| act(s, window, cx));
        });
    }

    /// Another project comes to the front of this window.
    pub fn leave(&mut self, cx: &mut Context<Self>) {
        self.shown = false;
        self.save_everything(cx);
        self.write_session(cx);
    }

    pub fn arrive(&mut self, cx: &mut Context<Self>) {
        self.shown = true;
        self.calls = false;
        let id = cx.entity_id();
        self.project.update(cx, |p, cx| {
            p.front = Some(id);
            p.refresh_git(cx);
        });
        cx.notify();
    }

    pub fn focus_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.active_tab().map(|t| t.focus(cx)).unwrap_or(self.focus.clone());
        window.focus(&focus, cx);
    }

    /// A quick look with nothing in it.
    pub fn is_unused(&self) -> bool {
        self.panes.iter().all(|p| p.tabs.is_empty()) && self.terminals.is_empty()
    }

    /// Something here wants the user, who is looking at another project.
    pub(super) fn call(&mut self, cx: &mut Context<Self>) {
        self.calls |= !self.shown;
        if let Some(shell) = self.shell.clone() {
            cx.defer(move |cx| { let _ = shell.update(cx, |_, cx| cx.notify()); });
        }
    }

    /// The working trees of this repository: how several agents work on one project without getting in each other's way.
    pub fn worktrees(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.project.read(cx).repo.clone() else { return self.show_toast("This project has no Git repository".into(), false, cx) };
        let root = repo.root.clone();
        let work = cx.background_executor().spawn(async move { repo.worktrees() });
        cx.spawn_in(window, async move |this, cx| {
            let found = work.await;
            let _ = this.update_in(cx, |w, window, cx| {
                let found = match found {
                    Ok(found) => found,
                    Err(error) => return w.show_toast(format!("{error:#}"), true, cx),
                };
                // The first is the repository itself, which is not a copy to remove.
                let others: Vec<_> = found.iter().skip(1).filter(|t| t.0 != root).cloned().collect();
                let mut items: Vec<_> = found
                    .into_iter()
                    .filter(|t| t.0 != root)
                    .map(|(path, branch)| navigate::item(navigate::glyph("branch"), branch, &projects::short_path(&path), Self::later(cx, move |w, window, cx| w.switch_to(path.clone(), false, window, cx))))
                    .collect();
                if !others.is_empty() {
                    items.push(navigate::item(navigate::glyph("close"), "Remove a worktree…", "the folder goes, the branch stays", Self::later(cx, move |w, window, cx| {
                        let items = others.iter().map(|(path, branch)| {
                            let (at, name) = (path.clone(), branch.clone());
                            navigate::item(navigate::glyph("branch"), branch.clone(), projects::short_path(path), Self::later(cx, move |w, window, cx| w.drop_worktree(at.clone(), name.clone(), window, cx)))
                        });
                        let items = items.collect();
                        w.pick("Remove which one?", "Filter", vec![], 0, "", 560., crate::picker::fixed(items), window, cx);
                    })));
                }
                items.push(navigate::item(navigate::glyph("plus"), "New worktree…", "a second folder on a branch of its own", Self::later(cx, |w, window, cx| w.new_worktree(window, cx))));
                w.pick("Worktrees", "Filter", vec![], 0, "", 560., crate::picker::fixed(items), window, cx);
            });
        })
        .detach();
    }

    fn new_worktree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt("Branch for the new worktree", "", "Create", window, cx, |w, branch, window, cx| {
            let branch = branch.trim().to_string();
            let Some(repo) = w.project.read(cx).repo.clone().filter(|_| !branch.is_empty()) else { return };
            let work = cx.background_executor().spawn(async move { repo.add_worktree(&branch) });
            cx.spawn_in(window, async move |this, cx| {
                let made = work.await;
                let _ = this.update_in(cx, |w, window, cx| match made {
                    Ok(path) => w.switch_to(path, false, window, cx),
                    Err(error) => w.show_toast(format!("{error:#}"), true, cx),
                });
            })
            .detach();
        });
    }

    pub(super) fn browse_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Open".into()) });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                let _ = this.update_in(cx, |w, window, cx| w.switch_to(paths[0].clone(), false, window, cx));
            }
        })
        .detach();
    }

    pub(super) fn clone_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let copied = cx.read_clipboard(ClipboardKind::Standard).and_then(|c| c.text()).filter(|t| t.lines().count() == 1 && (t.starts_with("git@") || t.contains("://"))).unwrap_or_default();
        self.prompt("Address of the repository", copied.trim(), "Choose a folder…", window, cx, |w, address, window, cx| {
            let address = address.trim().to_string();
            let name = projects::clone_name(&address);
            if name.is_empty() || address.starts_with('-') {
                return w.show_toast("That is not the address of a repository".into(), true, cx);
            }
            let paths = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Clone here".into()) });
            cx.spawn_in(window, async move |this, cx| {
                let Ok(Ok(Some(paths))) = paths.await else { return };
                let target = paths[0].join(&name);
                let _ = this.update(cx, |w, cx| w.show_toast(format!("Cloning {name}. It opens when it is here."), false, cx));
                let to = target.clone();
                let done = cx.background_executor().spawn(async move {
                    // Asking for a password has nowhere to show, so it fails instead of waiting for ever.
                    std::process::Command::new("git").args(["clone", "--", &address]).arg(&to).env("GIT_TERMINAL_PROMPT", "0").env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes").output()
                }).await;
                let _ = this.update_in(cx, |w, window, cx| match done {
                    Ok(out) if out.status.success() => w.switch_to(target, false, window, cx),
                    Ok(out) => w.show_toast(String::from_utf8_lossy(&out.stderr).trim().lines().last().unwrap_or("git clone failed").to_string(), true, cx),
                    Err(error) => w.show_toast(format!("git: {error}"), true, cx),
                });
            })
            .detach();
        });
    }

    fn new_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        let path = cx.prompt_for_new_path(&home, Some("project"));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else { return };
            let made = std::fs::create_dir_all(&path).and_then(|_| std::process::Command::new("git").arg("init").arg("-q").current_dir(&path).output());
            let _ = this.update_in(cx, |w, window, cx| match made {
                Ok(_) => w.switch_to(path, false, window, cx),
                Err(error) => w.show_toast(format!("{error}"), true, cx),
            });
        })
        .detach();
    }

    /// The next project of this window; with only one, the next window.
    pub fn next_project(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let own = window.window_handle().window_id();
        self.with_shell(window, cx, move |shell, window, cx| {
            if shell.rooms.len() > 1 {
                return shell.step(forward, window, cx);
            }
            let mut all = cx.windows();
            all.sort_by_key(|w| w.window_id());
            let at = all.iter().position(|w| w.window_id() == own).unwrap_or(0);
            let next = (at + if forward { 1 } else { all.len() - 1 }) % all.len();
            if let Some(next) = all.get(next).filter(|w| w.window_id() != own).copied() {
                cx.defer(move |cx| { let _ = next.update(cx, |_, window, _| window.activate_window()); });
            }
        });
    }
}
