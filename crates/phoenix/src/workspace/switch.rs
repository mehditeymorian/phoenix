//! Going from one project to another.
use super::*;
use crate::projects::{self, ProjectsEvent, ProjectsView};

impl Workspace {
    pub fn show_projects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.project.read(cx).root.clone();
        let mut open: Vec<PathBuf> = cx.windows().into_iter().filter_map(|w| w.downcast::<Workspace>()?.read(cx).ok()?.project.read(cx).root.clone()).collect();
        open.extend(current.clone());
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

    /// In place of this window, unless asked otherwise. A project that is open already comes to the front.
    pub fn switch_to(&mut self, path: PathBuf, own_window: bool, window: &mut Window, cx: &mut Context<Self>) {
        // A program that is running here would end with the window.
        let running = self.project.read(cx).debug.is_some() || self.runs.iter().any(|r| r.read(cx).exited.is_none());
        self.save_everything(cx);
        self.save_session(cx);
        let replace = (!own_window && !running).then(|| (window.window_handle(), window.window_bounds()));
        cx.defer(move |cx| projects::go_to(path, replace, cx));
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

    /// The next open project window, in a fixed order.
    pub fn next_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut all = cx.windows();
        all.sort_by_key(|w| w.window_id());
        let own = window.window_handle().window_id();
        let at = all.iter().position(|w| w.window_id() == own).unwrap_or(0);
        if let Some(next) = all.get((at + 1) % all.len().max(1)).filter(|w| w.window_id() != own).copied() {
            cx.defer(move |cx| {
                let _ = next.update(cx, |_, window, _| window.activate_window());
            });
        }
    }
}
