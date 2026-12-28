//! A window and the projects in it. Each project is a whole workspace with its own files, tools and layout; the
//! window shows one of them and keeps the others as they were.
use crate::Target;
use crate::project::Project;
use crate::settings::Settings;
use crate::workspace::Workspace;
use gpui::*;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub struct Room {
    pub root: Option<PathBuf>,
    /// None until it is first looked at, so ten open projects cost no more than the one in use.
    pub workspace: Option<Entity<Workspace>>,
    focus: Option<FocusHandle>,
}

pub struct Shell {
    pub rooms: Vec<Room>,
    pub active: usize,
}

/// What was open, for the next start.
#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    window: Vec<SavedWindow>,
}

#[derive(Serialize, Deserialize)]
struct SavedWindow {
    projects: Vec<PathBuf>,
    #[serde(default)]
    active: usize,
}

fn file() -> PathBuf {
    phoenix_core::paths::config_dir().join("open.toml")
}

/// The windows of last time, as (projects, which one was in front). Folders that are gone are left out.
pub fn saved() -> Vec<(Vec<PathBuf>, usize)> {
    let saved: Saved = std::fs::read_to_string(file()).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default();
    let windows = saved.window.into_iter().map(|w| {
        let front = w.projects.get(w.active).cloned();
        let projects: Vec<PathBuf> = w.projects.into_iter().filter(|p| p.is_dir()).collect();
        let active = projects.iter().position(|p| Some(p) == front.as_ref()).unwrap_or(0);
        (projects, active)
    });
    windows.filter(|w| !w.0.is_empty()).collect()
}

/// Writes down what is open, a moment later, when every window has settled.
fn remember(cx: &mut App) {
    cx.defer(|cx| {
        let window: Vec<SavedWindow> = shells(cx)
            .into_iter()
            .filter_map(|shell| {
                let shell = shell.read(cx).ok()?;
                let projects: Vec<PathBuf> = shell.rooms.iter().filter_map(|r| r.root.clone()).collect();
                let front = shell.rooms.get(shell.active).and_then(|r| r.root.clone());
                (!projects.is_empty()).then(|| SavedWindow { active: projects.iter().position(|p| Some(p) == front.as_ref()).unwrap_or(0), projects })
            })
            .collect();
        // The last window closing is not a wish to forget everything.
        if !window.is_empty() {
            let _ = std::fs::create_dir_all(phoenix_core::paths::config_dir());
            if let Err(error) = std::fs::write(file(), toml::to_string_pretty(&Saved { window }).unwrap_or_default()) {
                log::warn!("open.toml: {error}");
            }
        }
    });
}

pub fn shells(cx: &App) -> Vec<WindowHandle<Shell>> {
    cx.windows().into_iter().filter_map(|w| w.downcast::<Shell>()).collect()
}

/// Every project that is open in any window.
pub fn open_roots(cx: &App) -> Vec<PathBuf> {
    shells(cx).iter().filter_map(|s| s.read(cx).ok()).flat_map(|s| s.rooms.iter().filter_map(|r| r.root.clone())).collect()
}

/// The window to put another project into: the one in front, unless the user wants a window for each.
pub fn target(cx: &App) -> Option<WindowHandle<Shell>> {
    if Settings::of(cx).projects_in == "windows" {
        return None;
    }
    cx.active_window().and_then(|w| w.downcast::<Shell>()).or_else(|| shells(cx).into_iter().next())
}

/// Shows a project where it is open already, else opens it: in a tab, or in a window of its own.
pub fn go_to(path: PathBuf, own_window: bool, files: Vec<Target>, cx: &mut App) {
    let path = path.canonicalize().unwrap_or(path);
    let there = shells(cx).into_iter().find(|s| s.read(cx).is_ok_and(|s| s.rooms.iter().any(|r| r.root.as_deref() == Some(&path))));
    let place = there.or_else(|| if own_window { None } else { target(cx) });
    match place {
        Some(shell) => {
            let _ = shell.update(cx, |s, window, cx| {
                s.open(Some(path), files, window, cx);
                window.activate_window();
            });
        }
        None => crate::open_window(vec![path], 0, files, cx),
    }
}

impl Shell {
    pub fn new(roots: Vec<PathBuf>, active: usize, files: Vec<Target>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut shell = Self { rooms: Vec::new(), active: 0 };
        if roots.is_empty() {
            shell.rooms.push(Room { root: None, workspace: None, focus: None });
        }
        roots.iter().rev().for_each(|r| crate::settings::remember_project(r));
        shell.rooms.extend(roots.into_iter().map(|root| Room { root: Some(root), workspace: None, focus: None }));
        shell.show(active.min(shell.rooms.len() - 1), files, window, cx);
        shell
    }

    /// A window over a project that is open in another one too.
    pub fn over(project: Entity<Project>, files: Vec<Target>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let root = project.read(cx).root.clone();
        let workspace = cx.new(|cx| Workspace::over(project, window, cx));
        let mut shell = Self { rooms: vec![Room { root, workspace: Some(workspace.clone()), focus: None }], active: 0 };
        shell.enter(&workspace, files, window, cx);
        shell
    }

    pub fn front(&self) -> Option<&Entity<Workspace>> {
        self.rooms.get(self.active)?.workspace.as_ref()
    }

    pub fn open(&mut self, root: Option<PathBuf>, files: Vec<Target>, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.rooms.iter().position(|r| r.root == root).unwrap_or_else(|| {
            let room = Room { root, workspace: None, focus: None };
            // An empty quick look gives its place to the first project.
            let unused = |r: &Room| r.root.is_none() && r.workspace.as_ref().is_none_or(|w| w.read(cx).is_unused());
            match self.rooms.iter().position(unused) {
                Some(at) => {
                    self.rooms[at] = room;
                    at
                }
                None => {
                    self.rooms.push(room);
                    self.rooms.len() - 1
                }
            }
        });
        self.show(at, files, window, cx);
    }

    /// Brings one project to the front, loading it if this is the first look.
    pub fn show(&mut self, at: usize, files: Vec<Target>, window: &mut Window, cx: &mut Context<Self>) {
        if at >= self.rooms.len() {
            return;
        }
        if at != self.active && let Some(old) = self.rooms.get_mut(self.active) {
            old.focus = window.focused(cx);
            if let Some(workspace) = &old.workspace {
                workspace.update(cx, |w, cx| w.leave(cx));
            }
        }
        self.active = at;
        let workspace = match self.rooms[at].workspace.clone() {
            Some(workspace) => workspace,
            None => {
                let root = self.rooms[at].root.clone();
                let new = cx.new(|cx| Workspace::new(root, window, cx));
                self.rooms[at].workspace = Some(new.clone());
                self.enter(&new, files, window, cx);
                self.settle(window, cx);
                return;
            }
        };
        workspace.update(cx, |w, cx| w.arrive(cx));
        match self.rooms[at].focus.take() {
            Some(focus) => window.focus(&focus, cx),
            None => workspace.update(cx, |w, cx| w.focus_code(window, cx)),
        }
        workspace.update(cx, |w, cx| {
            for (path, at) in &files {
                w.open_path(path, *at, false, window, cx);
            }
        });
        self.settle(window, cx);
    }

    fn enter(&mut self, workspace: &Entity<Workspace>, files: Vec<Target>, window: &mut Window, cx: &mut Context<Self>) {
        let own = cx.entity().downgrade();
        workspace.update(cx, |w, cx| {
            w.shell = Some(own);
            window.focus(&w.focus, cx);
            if files.is_empty() || w.project.read(cx).root.is_some() {
                w.restore_session(window, cx);
            }
            for (path, at) in &files {
                w.open_path(path, *at, false, window, cx);
            }
            w.arrive(cx);
        });
    }

    fn settle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.rooms[self.active].root.as_ref().and_then(|r| r.file_name()).map_or("Phoenix".into(), |n| n.to_string_lossy().to_string());
        window.set_window_title(&title);
        remember(cx);
        cx.notify();
    }

    /// Closes one project. Its changes are saved, and its session comes back when it is opened again.
    pub fn close(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.rooms.len() < 2 {
            if let Some(workspace) = self.front().cloned() {
                workspace.update(cx, |w, cx| w.leave(cx));
            }
            return window.remove_window();
        }
        let room = self.rooms.remove(at);
        if let Some(workspace) = room.workspace {
            workspace.update(cx, |w, cx| w.leave(cx));
        }
        let was_front = at == self.active;
        if at < self.active {
            self.active -= 1;
        }
        if was_front {
            // The room that is gone has nothing left to remember.
            let next = at.min(self.rooms.len() - 1);
            self.active = next;
            self.show(next, Vec::new(), window, cx);
        } else {
            self.settle(window, cx);
        }
    }

    pub fn step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.rooms.len();
        self.show((self.active + if forward { 1 } else { count - 1 }) % count, Vec::new(), window, cx);
    }

    pub fn move_room(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from == to || from >= self.rooms.len() || to >= self.rooms.len() {
            return;
        }
        let room = self.rooms.remove(from);
        self.rooms.insert(to, room);
        self.active = match self.active {
            a if a == from => to,
            a if from < a && a <= to => a - 1,
            a if to <= a && a < from => a + 1,
            a => a,
        };
        remember(cx);
        cx.notify();
    }

    /// Gives a project a window of its own.
    pub fn detach(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.rooms.get(at).and_then(|r| r.root.clone()).filter(|_| self.rooms.len() > 1) else { return };
        self.close(at, window, cx);
        cx.defer(move |cx| crate::open_window(vec![root], 0, Vec::new(), cx));
    }

    /// The name on a tab, with its folder when two projects share one.
    pub fn name(&self, at: usize) -> (String, String) {
        let Some(root) = &self.rooms[at].root else { return ("Quick look".into(), String::new()) };
        let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "/".into());
        let own = name(root);
        let twin = self.rooms.iter().enumerate().any(|(i, r)| i != at && r.root.as_deref().is_some_and(|r| name(r) == own));
        let parent = if twin { root.parent().map(name).unwrap_or_default() } else { String::new() };
        (own, parent)
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(self.front().cloned())
    }
}
