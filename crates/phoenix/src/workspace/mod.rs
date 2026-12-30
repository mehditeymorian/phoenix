//! The window: editors in the middle, tool windows around them, popups above.
//! `navigate` holds the commands, `view` draws.
mod activity;
mod assist;
mod care;
mod data;
mod debug;
mod git;
mod git_more;
pub mod layout;
mod navigate;
pub mod places;
mod plugin;
mod switch;
mod tools;
mod view;
mod windows;

use crate::agent::AgentPanel;
use crate::dialogs::{FindBar, FindBarClosed, FindDialog, FindEvent, Page, SettingsEvent, SettingsView};
use crate::diff::{DiffEvent, DiffView};
use crate::editor::{Editor, EditorEvent, Mode};
use self::layout::{Node, Place, SavedPane, SavedTab, Session, Tools};
use crate::log_panel::LogPanel;
use crate::debug_panel::DebugPanel;
use crate::panels::*;
use crate::picker::{Dismissed, Picker, Source};
use crate::preview::{Picture, Preview, Shown};
use crate::project::{Project, ProjectEvent};
use crate::terminal::{Terminal, TerminalEvent};
use crate::tree::Tree;
use gpui::*;
use phoenix_core::lsp::Position;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize)]
pub enum Tool {
    Project,
    Commit,
    Structure,
    Agent,
    Database,
    Find,
    Run,
    Debug,
    Problems,
    Git,
    Terminal,
    /// A window of a plugin, by a number made from its name.
    Plugin(u32),
}

impl Tool {
    /// Where a tool is until the user moves it.
    pub fn home(self) -> Place {
        match self {
            Tool::Project | Tool::Commit => Place::LeftTop,
            Tool::Structure => Place::LeftBottom,
            Tool::Agent | Tool::Database => Place::RightTop,
            Tool::Plugin(_) => Place::RightBottom,
            _ => Place::BottomLeft,
        }
    }
}

#[derive(Clone)]
pub enum Tab {
    Editor { editor: Entity<Editor>, path: PathBuf, preview: bool },
    Diff(Entity<DiffView>),
    /// Anything else that fills a tab: the merge view, a table, a preview.
    View(ViewTab),
}

#[derive(Clone)]
pub struct ViewTab {
    /// One tab per key.
    pub key: String,
    pub title: SharedString,
    pub icon: &'static str,
    pub path: Option<PathBuf>,
    pub view: AnyView,
    pub focus: FocusHandle,
}

impl Tab {
    fn path(&self, cx: &App) -> PathBuf {
        match self {
            Tab::Editor { path, .. } => path.clone(),
            Tab::Diff(diff) => diff.read(cx).path.clone(),
            Tab::View(tab) => tab.path.clone().unwrap_or_default(),
        }
    }
    fn focus(&self, cx: &App) -> FocusHandle {
        match self {
            Tab::Editor { editor, .. } => editor.read(cx).focus.clone(),
            Tab::Diff(diff) => diff.read(cx).focus.clone(),
            Tab::View(tab) => tab.focus.clone(),
        }
    }
}

#[derive(Default)]
pub struct Pane {
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub find: Option<Entity<FindBar>>,
}

/// Whether the program last run here has come to its end.
fn terminal_ended(workspace: &Workspace, cx: &App) -> bool {
    workspace.runs.get(workspace.run).is_some_and(|r| r.read(cx).exited.is_some())
}

type Act = Rc<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>)>;

#[derive(Clone)]
pub struct MenuItem {
    pub label: String,
    /// None draws a separator.
    pub act: Option<Act>,
}

impl MenuItem {
    pub fn new(label: impl Into<String>, act: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static) -> Self {
        Self { label: label.into(), act: Some(Rc::new(act)) }
    }
    pub fn separator() -> Self {
        Self { label: String::new(), act: None }
    }
}

pub struct Prompt {
    title: String,
    text: String,
    button: String,
    input: Option<Entity<Editor>>,
    focus: FocusHandle,
    act: Rc<dyn Fn(&mut Workspace, String, &mut Window, &mut Context<Workspace>)>,
}

pub enum Overlay {
    Picker(Entity<Picker>),
    Find(Entity<FindDialog>),
    Settings(Entity<SettingsView>),
    Projects(Entity<crate::projects::ProjectsView>),
    Breakpoint(Entity<crate::debug_panel::BreakpointEdit>),
    Connect(Entity<crate::database::connect::Connect>),
    Prompt(Prompt),
    Menu(Point<Pixels>, Vec<MenuItem>),
    /// What uses memory, above the status bar.
    Memory,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Held {
    Left,
    Bar,
    Right,
}

pub struct Workspace {
    pub project: Entity<Project>,
    pub panes: Vec<Pane>,
    pub pane: usize,
    grid: Node,
    pub tools: Tools,
    /// Set in the first window of a project, which owns the session file.
    session: Option<PathBuf>,
    /// The window this is in, when it can hold more projects.
    pub shell: Option<WeakEntity<crate::shell::Shell>>,
    /// In front of its window. The others keep still: no focus, no popups.
    pub shown: bool,
    /// Which numbers show while the key for them is held.
    pub held: Option<Held>,
    holding: Task<()>,
    /// The key is held for another shortcut, so it shows nothing until it is let go.
    spoiled: bool,
    /// Something happened here while another project was in front.
    pub calls: bool,
    session_timer: Task<()>,
    tree: Entity<Tree>,
    commit: Entity<CommitPanel>,
    structure: Entity<StructurePanel>,
    find: Entity<FindPanel>,
    problems: Entity<ProblemsPanel>,
    log: Entity<LogPanel>,
    debug: Entity<DebugPanel>,
    agent: Entity<AgentPanel>,
    terminals: Vec<Entity<Terminal>>,
    terminal: usize,
    /// Program output, one tab per configuration.
    runs: Vec<Entity<Terminal>>,
    run: usize,
    overlay: Option<(Overlay, Vec<Subscription>)>,
    /// Has the keyboard while the popup is up.
    overlay_focus: Option<FocusHandle>,
    /// Popups that were put away.
    parked: Vec<windows::Parked>,
    /// The tool window used last.
    last_tool: Option<Tool>,
    return_focus: Option<FocusHandle>,
    toast: Option<(String, bool)>,
    /// Whether the note offers to undo what it tells, or to do it again.
    toast_back: Option<bool>,
    toast_timer: Task<()>,
    autosave: Task<()>,
    whispering: Task<()>,
    fetching: Task<()>,
    /// What a quiet request to the agent is doing, while it runs.
    assisting: Option<String>,
    /// The moving part of the bar in the status bar.
    slide: Entity<activity::Slide>,
    assist: Task<()>,
    /// Where text was changed, the latest last.
    edits: Vec<(PathBuf, Position)>,
    history: Vec<(PathBuf, Position)>,
    history_at: usize,
    pub recent: Vec<PathBuf>,
    /// Documents that have been shown, by the editor they belong to.
    previews: std::collections::HashMap<EntityId, Entity<Preview>>,
    closed: Vec<PathBuf>,
    data: Entity<crate::database::panel::DatabasePanel>,
    consoles: std::collections::HashMap<String, WeakEntity<crate::database::view::Console>>,
    /// The profile whose costs are shown beside code: it and the measure.
    costs: Option<(Rc<phoenix_core::profile::Profile>, usize)>,
    covered: std::collections::BTreeMap<String, std::collections::BTreeMap<u32, u64>>,
    pub plugins: Entity<crate::plugins::Plugins>,
    plugin_panels: std::collections::HashMap<u32, Entity<crate::plugins::PluginPanel>>,
    /// Told when a popup closes, whatever closed it.
    on_dismiss: Option<Rc<dyn Fn(&mut App)>>,
    waiting_menu: Option<(Point<Pixels>, Vec<MenuItem>)>,
    agent_waiting: bool,
    pub focus: FocusHandle,
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Workspace {
    pub fn new(root: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let session = root.as_ref().map(|r| phoenix_core::paths::project_cache(&r.canonicalize().unwrap_or_else(|_| r.clone())).join("session.json"));
        let project = cx.new(|cx| Project::new(root, cx));
        let mut this = Self::over(project, window, cx);
        this.session = session;
        this
    }

    /// A window over a project that may already be open in another one. Both are complete.
    pub fn over(project: Entity<Project>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let has_root = project.read(cx).root.is_some();
        let id = cx.entity_id();
        project.update(cx, |p, _| {
            p.windows += 1;
            p.front = Some(id);
        });
        let weak = cx.entity().downgrade();
        cx.subscribe_in(&project, window, Self::on_project_event).detach();
        cx.observe(&project, |_, _, cx| cx.notify()).detach();
        let own = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = own.update(cx, |this, cx| this.begin_features(cx));
        });
        // Any other key means that Command is held for a shortcut, not for the numbers.
        cx.observe_keystrokes(|this, event, _, cx| {
            let key = &event.keystroke;
            // Only while it is held: what was typed before does not count.
            let held = if cfg!(target_os = "macos") { key.modifiers.platform } else { key.modifiers.control };
            if held && !(key.key.len() == 1 && "0123456789!@#$%^&*()".contains(&key.key)) {
                this.spoiled = true;
                this.let_go(cx);
            }
        })
        .detach();
        // For the test on a Mac: what each key press was taken for.
        if std::env::var_os("PHOENIX_KEYS").is_some() {
            cx.observe_keystrokes(|this, event, _, _| if this.shown { log::info!("keys {} -> {}", event.keystroke.unparse(crate::keymap::system()), event.action.as_ref().map_or("text", |a| a.name())) }).detach();
        }
        // Vim gets keys before shortcuts do, and only while a file has the keyboard.
        let (this, own) = (cx.entity().downgrade(), window.window_handle().window_id());
        cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle().window_id() != own || !crate::vim::is_on(cx) || event.keystroke.is_modifier_key() {
                return;
            }
            let Some(editor) = this.upgrade().and_then(|w| { let w = w.read(cx); w.overlay.is_none().then(|| w.active_editor()).flatten() }) else { return };
            let focus = editor.read(cx).focus.clone();
            if focus.is_focused(window) && editor.update(cx, |e, cx| e.vim_key(&event.keystroke, window, cx)) {
                cx.stop_propagation();
            }
        })
        .detach();
        // When the focused field goes away with its panel, shortcuts would have nowhere to go.
        cx.on_focus_lost(window, |this, window, cx| {
            let focus = match &this.overlay {
                _ if !this.shown => return,
                Some(_) => return,
                None => this.active_tab().map(|t| t.focus(cx)).unwrap_or(this.focus.clone()),
            };
            window.focus(&focus, cx);
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            // Leaving the app saves.
            if !this.shown {
                // Saved when it left the front.
            } else if window.is_window_active() {
                let id = cx.entity_id();
                this.project.update(cx, |p, _| p.front = Some(id));
            } else {
                this.save_everything(cx);
                this.save_session(cx);
                // Going to another app with the key down.
                this.let_go(cx);
            }
        })
        .detach();
        cx.on_release(|this, cx| {
            this.write_session(cx);
            this.project.update(cx, |p, _| {
                p.windows -= 1;
                if p.windows == 0 {
                    p.close();
                }
            });
        })
        .detach();
        let databases = project.read(cx).databases.clone().unwrap_or_else(|| {
            let databases = cx.new(|cx| crate::database::Databases::new(&project, cx));
            project.update(cx, |p, _| p.databases = Some(databases.clone()));
            databases
        });
        let plugins = project.read(cx).plugins.clone().unwrap_or_else(|| {
            let plugins = cx.new(|cx| crate::plugins::Plugins::new(&project, cx));
            project.update(cx, |p, _| p.plugins = Some(plugins.clone()));
            plugins
        });
        cx.subscribe_in(&plugins, window, Self::on_plugin_event).detach();
        let data = cx.new(|cx| crate::database::panel::DatabasePanel::new(databases, weak.clone(), window, cx));
        let mut tools = Tools::default();
        if has_root {
            tools.show(Tool::Project);
        }
        Self {
            tree: cx.new(|cx| Tree::new(project.clone(), weak.clone(), cx)),
            commit: cx.new(|cx| CommitPanel::new(project.clone(), weak.clone(), window, cx)),
            structure: cx.new(|_| StructurePanel::new(weak.clone())),
            find: cx.new(|_| FindPanel::new(project.clone(), weak.clone())),
            problems: cx.new(|cx| ProblemsPanel::new(project.clone(), weak.clone(), cx)),
            log: cx.new(|cx| LogPanel::new(project.clone(), weak.clone(), window, cx)),
            debug: cx.new(|cx| DebugPanel::new(project.clone(), weak.clone(), window, cx)),
            agent: cx.new(|cx| AgentPanel::new(project.clone(), weak.clone(), window, cx)),
            project,
            panes: vec![Pane::default()],
            pane: 0,
            grid: Node::Pane(0),
            tools,
            session: None,
            shell: None,
            shown: true,
            calls: false,
            held: None,
            holding: Task::ready(()),
            spoiled: false,
            session_timer: Task::ready(()),
            terminals: Vec::new(),
            terminal: 0,
            runs: Vec::new(),
            run: 0,
            overlay: None,
            overlay_focus: None,
            parked: Vec::new(),
            last_tool: None,
            return_focus: None,
            toast: None,
            toast_back: None,
            toast_timer: Task::ready(()),
            autosave: Task::ready(()),
            whispering: Task::ready(()),
            fetching: Task::ready(()),
            assisting: None,
            slide: cx.new(|_| activity::Slide::new()),
            assist: Task::ready(()),
            edits: Vec::new(),
            history: Vec::new(),
            history_at: 0,
            recent: Vec::new(),
            previews: Default::default(),
            closed: Vec::new(),
            data,
            consoles: Default::default(),
            costs: None,
            covered: Default::default(),
            plugins,
            plugin_panels: Default::default(),
            on_dismiss: None,
            waiting_menu: None,
            agent_waiting: false,
            focus: cx.focus_handle(),
        }
    }

    fn on_project_event(&mut self, _: &Entity<Project>, event: &ProjectEvent, window: &mut Window, cx: &mut Context<Self>) {
        // With two windows on a project, the one in use answers.
        let front = self.project.read(cx).front == Some(cx.entity_id());
        if !self.shown {
            // Nothing may take the keyboard from the project in front; a mark on the tab says that something waits.
            if let ProjectEvent::Error(_) | ProjectEvent::Paused(..) | ProjectEvent::Conflicts = event {
                self.call(cx);
            }
            if let ProjectEvent::Error(_) | ProjectEvent::Notice(_) | ProjectEvent::Did(_) | ProjectEvent::Needs(_) | ProjectEvent::Conflicts = event {
                return;
            }
            if let ProjectEvent::Paused(path, line) = event {
                self.show_tool(Tool::Debug, cx);
                return self.mark_paused(Some((path.clone(), *line)), cx);
            }
        }
        match event {
            ProjectEvent::Error(_) | ProjectEvent::Needs(_) | ProjectEvent::Notice(_) | ProjectEvent::Did(_) | ProjectEvent::Paused(..) | ProjectEvent::Conflicts if !front => {}
            ProjectEvent::Needs(program) => self.install_tool(program.clone(), None, window, cx),
            ProjectEvent::Error(text) => self.show_toast(text.clone(), true, cx),
            ProjectEvent::Notice(text) => self.show_toast(text.clone(), false, cx),
            ProjectEvent::Did(text) => self.show_done(text.clone(), true, cx),
            ProjectEvent::Paused(path, line) => {
                self.open_path(path, Some(Position { line: *line, column: 0 }), true, window, cx);
                self.show_tool(Tool::Debug, cx);
                self.mark_paused(Some((path.clone(), *line)), cx);
                cx.activate(true);
            }
            ProjectEvent::Debug => {
                if self.project.read(cx).debug.as_ref().is_none_or(|d| d.paused.is_none()) {
                    self.mark_paused(None, cx);
                }
            }
            ProjectEvent::Conflicts => {
                self.show_tool(Tool::Commit, cx);
                let count = self.project.read(cx).git.conflicts.iter().filter(|c| !c.resolved).count();
                self.show_toast(format!("{count} file{} changed on both sides", if count == 1 { "" } else { "s" }), false, cx);
                self.next_conflict(window, cx);
            }
            ProjectEvent::Servers => {
                for editor in self.editors() {
                    editor.update(cx, |e, cx| e.server_ready(cx));
                }
            }
            _ => {}
        }
        cx.notify();
    }

    fn mark_paused(&mut self, at: Option<(PathBuf, u32)>, cx: &mut Context<Self>) {
        for pane in &self.panes {
            for tab in &pane.tabs {
                if let Tab::Editor { editor, path, .. } = tab {
                    let line = at.as_ref().filter(|(p, _)| p == path).map(|(_, l)| *l);
                    editor.update(cx, |e, cx| {
                        if e.paused_line != line {
                            e.paused_line = line;
                            cx.notify();
                        }
                    });
                }
            }
        }
    }

    pub fn show_toast(&mut self, text: String, error: bool, cx: &mut Context<Self>) {
        self.toast = Some((text, error));
        self.toast_back = None;
        self.toast_timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(if error { 9 } else { 4 })).await;
            let _ = this.update(cx, |this, cx| {
                this.toast = None;
                cx.notify();
            });
        });
        cx.notify();
    }

    /// A note with a way back: Undo for something that was done, Redo for something that was undone.
    pub fn show_done(&mut self, text: String, undo: bool, cx: &mut Context<Self>) {
        self.show_toast(text, false, cx);
        self.toast_back = Some(undo);
        self.toast_timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(9)).await;
            let _ = this.update(cx, |this, cx| {
                this.toast = None;
                cx.notify();
            });
        });
    }

    // ---------------------------------------------------------------- tabs

    fn editors(&self) -> Vec<Entity<Editor>> {
        let tabs = self.panes.iter().flat_map(|p| &p.tabs);
        tabs.filter_map(|t| if let Tab::Editor { editor, .. } = t { Some(editor.clone()) } else { None }).collect()
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        let pane = &self.panes[self.pane];
        pane.tabs.get(pane.active)
    }

    pub fn active_editor(&self) -> Option<Entity<Editor>> {
        match self.active_tab()? {
            Tab::Editor { editor, .. } => Some(editor.clone()),
            _ => None,
        }
    }

    pub fn active_path(&self, cx: &App) -> Option<PathBuf> {
        self.active_tab().map(|t| t.path(cx))
    }

    pub fn open_path(&mut self, path: &Path, at: Option<Position>, preview: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.remember(cx);
        if crate::preview::is_picture(path) {
            return self.open_picture(path, window, cx);
        }
        if let Some(editor) = self.show_file(path, preview, window, cx) {
            if let Some(at) = at {
                editor.update(cx, |e, cx| e.go_to(at, cx));
            }
            let focus = editor.read(cx).focus.clone();
            window.focus(&focus, cx);
            self.remember(cx);
        }
    }

    fn open_picture(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.new(|cx| Picture::new(path.to_path_buf(), cx));
        let focus = view.read(cx).focus.clone();
        let title = path.file_name().unwrap_or_default().to_string_lossy().to_string();
        self.open_view(ViewTab { key: format!("picture:{}", path.display()), title: title.into(), icon: "file", path: Some(path.to_path_buf()), view: view.into(), focus }, window, cx);
    }

    /// Shows the source, the document, or both side by side.
    pub fn show_as(&mut self, shown: Shown, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else { return };
        if !self.active_path(cx).is_some_and(|p| crate::preview::has_preview(&p)) {
            return self.show_toast("This kind of file has no preview".into(), false, cx);
        }
        let id = editor.entity_id();
        if let Some(preview) = self.previews.get(&id) {
            return preview.update(cx, |p, cx| {
                p.shown = shown;
                cx.notify();
            });
        }
        let (project, weak) = (self.project.clone(), cx.entity().downgrade());
        let preview = cx.new(|cx| Preview::new(&editor, project, weak, shown, cx));
        cx.observe_release(&editor, move |this, _, _| {
            this.previews.remove(&id);
        })
        .detach();
        self.previews.insert(id, preview);
        cx.notify();
    }

    /// Shows a file without taking the keyboard, for walking the project tree.
    pub fn preview_path(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if crate::preview::is_picture(path) {
            return self.open_picture(path, window, cx);
        }
        self.show_file(path, true, window, cx);
    }

    fn show_file(&mut self, path: &Path, preview: bool, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<Editor>> {
        let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        self.recent.retain(|p| *p != path);
        self.recent.insert(0, path.clone());
        self.recent.truncate(60);
        // After the file is there, so that a plugin can read it and draw on it.
        let (plugins, opened) = (self.plugins.clone(), path.clone());
        cx.defer(move |cx| plugins.update(cx, |p, cx| p.tell("opened", &opened, true, cx)));
        let pane = &mut self.panes[self.pane];
        let known = pane.tabs.iter().position(|t| matches!(t, Tab::Editor { path: p, .. } if *p == path));
        if let Some(at) = known {
            pane.active = at;
            pane.find = None;
            let Tab::Editor { editor, preview: temporary, .. } = &mut pane.tabs[at] else { return None };
            *temporary &= preview;
            let editor = editor.clone();
            self.focus_changed(cx);
            return Some(editor);
        }
        let buffer = match self.project.update(cx, |p, cx| p.open_buffer(&path, cx)) {
            Ok(buffer) => buffer,
            Err(error) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                self.show_toast(format!("Cannot open {name}: {error:#}"), true, cx);
                return None;
            }
        };
        let project = self.project.downgrade();
        let editor = cx.new(|cx| Editor::new(buffer, Some(project), Mode::Code, window, cx));
        cx.subscribe_in(&editor, window, Self::on_editor_event).detach();
        if self.costs.is_some() {
            self.mark_costs(&editor, cx);
        }
        if !self.covered.is_empty() {
            self.mark_coverage(&editor, cx);
        }
        let pane = &mut self.panes[self.pane];
        pane.find = None;
        let tab = Tab::Editor { editor: editor.clone(), path, preview };
        // One preview tab at a time, reused in place.
        match pane.tabs.iter().position(|t| matches!(t, Tab::Editor { preview: true, .. })) {
            Some(at) if preview => {
                pane.tabs[at] = tab;
                pane.active = at;
            }
            _ => {
                let at = (pane.active + 1).min(pane.tabs.len());
                pane.tabs.insert(at, tab);
                pane.active = at;
            }
        }
        self.focus_changed(cx);
        Some(editor)
    }

    fn on_editor_event(&mut self, editor: &Entity<Editor>, event: &EditorEvent, window: &mut Window, cx: &mut Context<Self>) {
        let path = editor.read(cx).buffer.read(cx).path.clone();
        match event {
            EditorEvent::Changed => {
                self.save_soon(cx);
                self.whisper(editor, cx);
                if let Some(path) = path.clone() {
                    self.plugins.update(cx, |p, cx| p.typed(path, cx));
                }
                if let Some(path) = path.filter(|_| editor.read(cx).buffer.read(cx).is_dirty()) {
                    let at = editor.read(cx).position(cx);
                    self.edits.retain(|(p, old)| *p != path || old.line.abs_diff(at.line) > 3);
                    self.edits.push((path, at));
                    let extra = self.edits.len().saturating_sub(60);
                    self.edits.drain(..extra);
                }
                for tab in self.panes.iter_mut().flat_map(|p| &mut p.tabs) {
                    if let Tab::Editor { editor: e, preview, .. } = tab
                        && e == editor
                        && editor.read(cx).buffer.read(cx).is_dirty()
                    {
                        *preview = false;
                    }
                }
            }
            EditorEvent::Moved => {
                self.focus_changed(cx);
                self.whisper(editor, cx);
            }
            EditorEvent::ToggleBreakpoint(line) => {
                if let Some(path) = path {
                    self.project.update(cx, |p, cx| p.toggle_breakpoint(&path, *line, cx));
                    editor.update(cx, |_, cx| cx.notify());
                }
            }
            EditorEvent::BreakpointMenu(line, at) => {
                if let Some(path) = path {
                    self.breakpoint_menu(path, *line, *at, window, cx);
                }
            }
            EditorEvent::PluginRun(plugin, command, line) => {
                let at = Position { line: *line, column: 0 };
                editor.update(cx, |e, cx| e.go_to(at, cx));
                self.plugin_command(&format!("{plugin}/{command}"), cx);
            }
            EditorEvent::Say(text) => self.show_toast(text.clone(), false, cx),
            EditorEvent::Open(path) => {
                let path = self.project.read(cx).root.clone().unwrap_or_default().join(path);
                if path.is_file() { self.open_path(&path, None, false, window, cx) } else { self.show_toast(format!("{} does not exist", path.display()), true, cx) }
            }
            EditorEvent::RunMenu(line, at) => self.run_menu(editor, *line, *at, window, cx),
            EditorEvent::GoToDefinition => self.locate("textDocument/definition", window, cx),
            EditorEvent::ShowChange => {
                let repo = self.project.read(cx).repo.clone();
                if let (Some(repo), Some(path)) = (repo, path)
                    && let Ok(relative) = path.strip_prefix(&repo.root)
                {
                    self.diff_with_head(&relative.to_string_lossy(), window, cx);
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// Tells the project, and through it any agent, what is in front of the user.
    fn focus_changed(&mut self, cx: &mut Context<Self>) {
        let text = self.active_editor().and_then(|editor| {
            let editor = editor.read(cx);
            let path = editor.buffer.read(cx).path.clone()?;
            let selection = editor.selected_text(cx);
            let place = format!("{}:{}", self.project.read(cx).relative(&path), editor.position(cx).line + 1);
            Some(if selection.is_empty() { place } else { format!("{place}\nSelected:\n{selection}") })
        });
        self.project.read(cx).set_focus(text);
        self.save_session(cx);
        self.structure.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    pub fn select_tab(&mut self, pane: usize, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.pane = pane;
        let Some(tab) = self.panes[pane].tabs.get(at).cloned() else { return };
        self.panes[pane].active = at;
        self.panes[pane].find = None;
        window.focus(&tab.focus(cx), cx);
        self.focus_changed(cx);
    }

    pub fn close_tab(&mut self, pane: usize, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        if at >= self.panes[pane].tabs.len() {
            return;
        }
        let tab = self.panes[pane].tabs.remove(at);
        if let Tab::Editor { editor, path, .. } = &tab {
            let buffer = editor.read(cx).buffer.clone();
            if buffer.read(cx).is_dirty() {
                self.project.update(cx, |p, cx| p.save(buffer, cx)).detach();
            }
            self.closed.push(path.clone());
        }
        let p = &mut self.panes[pane];
        if p.active > at || p.active >= p.tabs.len() {
            p.active = p.active.saturating_sub(1);
        }
        p.find = None;
        if p.tabs.is_empty() && self.panes.len() > 1 {
            self.drop_pane(pane);
        }
        let focus = self.active_tab().map(|t| t.focus(cx)).unwrap_or(self.focus.clone());
        window.focus(&focus, cx);
        self.focus_changed(cx);
    }

    fn open_diff(&mut self, view: Entity<DiffView>, window: &mut Window, cx: &mut Context<Self>) {
        cx.subscribe_in(&view, window, |this, _, event, window, cx| {
            let DiffEvent::Open(path, line) = event;
            this.open_path(path, Some(Position { line: *line, column: 0 }), false, window, cx);
        })
        .detach();
        let pane = &mut self.panes[self.pane];
        pane.find = None;
        match pane.tabs.iter().position(|t| matches!(t, Tab::Diff(_))) {
            Some(at) => {
                pane.tabs[at] = Tab::Diff(view);
                pane.active = at;
            }
            None => {
                pane.tabs.push(Tab::Diff(view));
                pane.active = pane.tabs.len() - 1;
            }
        }
        self.focus_changed(cx);
    }

    pub fn open_view(&mut self, tab: ViewTab, window: &mut Window, cx: &mut Context<Self>) {
        let known = self.panes.iter().enumerate().find_map(|(p, pane)| Some((p, pane.tabs.iter().position(|t| matches!(t, Tab::View(v) if v.key == tab.key))?)));
        let (pane, at) = known.unwrap_or_else(|| {
            let pane = &mut self.panes[self.pane];
            let at = (pane.active + 1).min(pane.tabs.len());
            pane.tabs.insert(at, Tab::View(tab));
            (self.pane, at)
        });
        self.select_tab(pane, at, window, cx);
    }

    pub fn close_view(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        for pane in (0..self.panes.len()).rev() {
            if let Some(at) = self.panes[pane].tabs.iter().position(|t| matches!(t, Tab::View(v) if v.key == key)) {
                return self.close_tab(pane, at, window, cx);
            }
        }
    }

    pub fn save_everything(&mut self, cx: &mut Context<Self>) {
        for buffer in self.project.read(cx).dirty_buffers(cx) {
            // A file that also changed on disk waits for the user's choice.
            if !buffer.read(cx).conflict {
                self.project.update(cx, |p, cx| p.save(buffer, cx)).detach();
            }
        }
    }

    // ---------------------------------------------------------------- splits and sessions

    fn drop_pane(&mut self, pane: usize) {
        self.panes.remove(pane);
        self.grid.remove(pane);
        self.pane = if self.pane > pane { self.pane - 1 } else { self.pane.min(self.panes.len() - 1) };
    }

    /// Makes an empty pane beside another and returns its number.
    fn add_pane(&mut self, beside: usize, down: bool, before: bool) -> usize {
        let new = self.panes.len();
        self.panes.push(Pane::default());
        self.grid.split(beside, new, down, before);
        new
    }

    /// Moves a tab to another pane, in front of the tab at `to` or last.
    pub fn move_tab(&mut self, from: (usize, usize), pane: usize, to: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        if from.1 >= self.panes[from.0].tabs.len() {
            return;
        }
        let mut tab = self.panes[from.0].tabs.remove(from.1);
        if let Tab::Editor { preview, .. } = &mut tab {
            *preview = false;
        }
        let source = &mut self.panes[from.0];
        source.active = source.active.min(source.tabs.len().saturating_sub(1));
        source.find = None;
        let target = &mut self.panes[pane];
        let mut at = to.unwrap_or(target.tabs.len());
        if from.0 == pane && from.1 < at {
            at -= 1;
        }
        // The same file already open there: show that one.
        let path = tab.path(cx);
        let twin = matches!(tab, Tab::Editor { .. }).then(|| target.tabs.iter().position(|t| matches!(t, Tab::Editor { path: p, .. } if *p == path))).flatten();
        let at = twin.unwrap_or_else(|| {
            let at = at.min(target.tabs.len());
            target.tabs.insert(at, tab);
            at
        });
        let mut pane = pane;
        if self.panes[from.0].tabs.is_empty() && from.0 != pane {
            self.drop_pane(from.0);
            pane -= (from.0 < pane) as usize;
        }
        self.select_tab(pane, at, window, cx);
    }

    pub fn split_with_tab(&mut self, from: (usize, usize), beside: usize, down: bool, before: bool, window: &mut Window, cx: &mut Context<Self>) {
        // Splitting off the only tab of a pane beside itself would change nothing.
        if from.0 == beside && self.panes[beside].tabs.len() < 2 {
            return;
        }
        let new = self.add_pane(beside, down, before);
        self.move_tab(from, new, None, window, cx);
    }

    /// Opens the current file a second time, beside or below.
    pub fn split(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else { return };
        let (Some(path), at) = (editor.read(cx).buffer.read(cx).path.clone(), editor.read(cx).position(cx)) else { return };
        let new = self.add_pane(self.pane, down, false);
        self.pane = new;
        self.open_path(&path, Some(at), false, window, cx);
    }

    pub fn unsplit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active = self.active_path(cx);
        while self.panes.len() > 1 {
            let last = self.panes.len() - 1;
            for tab in std::mem::take(&mut self.panes[last].tabs) {
                let path = tab.path(cx);
                let first = &mut self.panes[0];
                if !matches!(&tab, Tab::Editor { .. }) || !first.tabs.iter().any(|t| matches!(t, Tab::Editor { path: p, .. } if *p == path)) {
                    first.tabs.push(tab);
                }
            }
            self.drop_pane(last);
        }
        self.pane = 0;
        let at = active.and_then(|p| self.panes[0].tabs.iter().position(|t| t.path(cx) == p)).unwrap_or(0);
        self.select_tab(0, at, window, cx);
    }

    /// Moves the keyboard to the next pane, in the order they appear.
    pub fn next_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let order = self.grid.leaves();
        let at = order.iter().position(|p| *p == self.pane).unwrap_or(0);
        let next = order[(at + 1) % order.len()];
        self.select_tab(next, self.panes[next].active, window, cx);
    }

    /// Opens this project, or just moves this file, into another complete window.
    pub fn new_window(&mut self, with_tab: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mut files = Vec::new();
        if let (true, Some(editor)) = (with_tab, self.active_editor()) {
            files.extend(self.active_path(cx).map(|p| (p, Some(editor.read(cx).position(cx)))));
            let (pane, at) = (self.pane, self.panes[self.pane].active);
            self.close_tab(pane, at, window, cx);
        }
        crate::open_project_window(self.project.clone(), files, cx);
    }

    /// Writes the session a moment after things settle.
    pub fn save_session(&mut self, cx: &mut Context<Self>) {
        self.close_plugin_panels(cx);
        if self.session.is_some() {
            self.session_timer = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(700)).await;
                let _ = this.update(cx, |this, cx| this.write_session(cx));
            });
        }
    }

    fn write_session(&self, cx: &App) {
        let Some(file) = &self.session else { return };
        let panes = self.panes.iter().map(|pane| {
            let mut active = 0;
            let mut tabs = Vec::new();
            for (i, tab) in pane.tabs.iter().enumerate() {
                if let Tab::Editor { editor, path, preview: false } = tab {
                    if i == pane.active {
                        active = tabs.len();
                    }
                    let at = editor.read(cx).position(cx);
                    tabs.push(SavedTab { path: path.clone(), line: at.line, column: at.column });
                }
            }
            SavedPane { tabs, active }
        });
        let session = Session { tools: self.tools.clone(), grid: self.grid.clone(), panes: panes.collect(), pane: self.pane };
        let _ = std::fs::create_dir_all(file.parent().unwrap());
        if let Err(error) = std::fs::write(file, serde_json::to_string(&session).unwrap_or_default()) {
            log::warn!("saving the session: {error}");
        }
    }

    pub fn restore_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_deref().and_then(Session::load) else { return };
        self.tools = session.tools;
        self.grid = session.grid;
        self.panes = session.panes.iter().map(|_| Pane::default()).collect();
        for (i, pane) in session.panes.iter().enumerate() {
            self.pane = i;
            for tab in pane.tabs.iter().filter(|t| t.path.is_file()) {
                if let Some(editor) = self.show_file(&tab.path, false, window, cx) {
                    editor.update(cx, |e, cx| e.go_to(Position { line: tab.line, column: tab.column }, cx));
                }
            }
            self.panes[i].active = pane.active.min(self.panes[i].tabs.len().saturating_sub(1));
        }
        // Panes whose files are gone close up.
        self.pane = session.pane;
        for i in (0..self.panes.len()).rev() {
            if self.panes[i].tabs.is_empty() && self.panes.len() > 1 {
                self.drop_pane(i);
            }
        }
        if let Some(tab) = self.active_tab() {
            window.focus(&tab.focus(cx), cx);
        }
        let ids: Vec<u32> = self.plugins.read(cx).panels().map(|p| crate::plugins::panel_id(&p.0)).collect();
        self.tools.close_plugins(&ids);
        for id in ids {
            if self.tools.is_open(Tool::Plugin(id)) {
                self.show_plugin_panel(id, cx);
            }
        }
        if self.tools.is_open(Tool::Git) {
            self.log.update(cx, |l, cx| l.show(None, cx));
        }
        self.focus_changed(cx);
    }

    // ---------------------------------------------------------------- history

    fn remember(&mut self, cx: &App) {
        let Some(editor) = self.active_editor() else { return };
        let Some(path) = editor.read(cx).buffer.read(cx).path.clone() else { return };
        let at = editor.read(cx).position(cx);
        if let Some((p, last)) = self.history.get(self.history_at)
            && *p == path
            && last.line.abs_diff(at.line) < 4
        {
            self.history[self.history_at].1 = at;
            return;
        }
        self.history.truncate(self.history_at + 1);
        self.history.push((path, at));
        if self.history.len() > 200 {
            self.history.remove(0);
        }
        self.history_at = self.history.len() - 1;
    }

    fn travel(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.remember(cx);
        let next = if back { self.history_at.checked_sub(1) } else { Some(self.history_at + 1) };
        let Some((path, at)) = next.and_then(|n| self.history.get(n)).cloned() else { return };
        self.history_at = next.unwrap();
        if let Some(editor) = self.show_file(&path, true, window, cx) {
            editor.update(cx, |e, cx| e.go_to(at, cx));
            let focus = editor.read(cx).focus.clone();
            window.focus(&focus, cx);
        }
    }

    // ---------------------------------------------------------------- popups

    fn set_overlay(&mut self, overlay: Overlay, focus: FocusHandle, subscriptions: Vec<Subscription>, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_none() {
            self.return_focus = window.focused(cx);
        }
        crate::ui::MENU_OPEN.store(matches!(overlay, Overlay::Menu(..) | Overlay::Memory), std::sync::atomic::Ordering::Relaxed);
        self.overlay = Some((overlay, subscriptions));
        window.focus(&focus, cx);
        self.overlay_focus = Some(focus);
        cx.notify();
    }

    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(closed) = self.on_dismiss.take() {
            // After whatever the choice itself does.
            cx.defer(move |cx| closed(cx));
        }
        crate::ui::MENU_OPEN.store(false, std::sync::atomic::Ordering::Relaxed);
        if self.overlay.take().is_some() {
            self.give_back_keyboard(window, cx);
        }
    }

    /// To what had it before the popup.
    fn give_back_keyboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.return_focus.take().or_else(|| self.active_tab().map(|t| t.focus(cx))).unwrap_or(self.focus.clone());
        window.focus(&focus, cx);
        self.keep_keyboard(window, cx);
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn pick(&mut self, title: &str, hint: &str, tabs: Vec<&str>, tab: usize, initial: &str, width: f32, source: Source, window: &mut Window, cx: &mut Context<Self>) {
        let picker = Picker::new(title.to_string(), hint, tabs, tab, initial, width, source, window, cx);
        let subscription = cx.subscribe_in(&picker, window, |this, _, _: &Dismissed, window, cx| this.dismiss(window, cx));
        let focus = picker.focus_handle(cx);
        self.set_overlay(Overlay::Picker(picker), focus, vec![subscription], window, cx);
    }

    pub fn show_menu(&mut self, at: Point<Pixels>, items: Vec<MenuItem>, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.focus.clone();
        self.set_overlay(Overlay::Menu(at, items), focus, Vec::new(), window, cx);
    }

    pub fn confirm(&mut self, title: &str, text: &str, button: &str, window: &mut Window, cx: &mut Context<Self>, act: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static) {
        let focus = cx.focus_handle();
        let act = Rc::new(move |this: &mut Self, _: String, window: &mut Window, cx: &mut Context<Self>| act(this, window, cx));
        let prompt = Prompt { title: title.into(), text: text.into(), button: button.into(), input: None, focus: focus.clone(), act };
        self.set_overlay(Overlay::Prompt(prompt), focus, Vec::new(), window, cx);
    }

    /// Asks for one line of text.
    pub fn prompt(&mut self, title: &str, initial: &str, button: &str, window: &mut Window, cx: &mut Context<Self>, act: impl Fn(&mut Self, String, &mut Window, &mut Context<Self>) + 'static) {
        let input = Editor::field("", window, cx);
        input.update(cx, |i, cx| i.set_value(initial, cx));
        let subscription = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            EditorEvent::Confirm => this.accept_prompt(window, cx),
            EditorEvent::Cancelled => this.dismiss(window, cx),
            _ => {}
        });
        let focus = input.read(cx).focus.clone();
        let prompt = Prompt { title: title.into(), text: String::new(), button: button.into(), input: Some(input), focus: focus.clone(), act: Rc::new(act) };
        self.set_overlay(Overlay::Prompt(prompt), focus, vec![subscription], window, cx);
    }

    fn accept_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((Overlay::Prompt(prompt), _)) = &self.overlay else { return };
        let (act, text) = (prompt.act.clone(), prompt.input.as_ref().map(|i| i.read(cx).text(cx)).unwrap_or_default());
        self.dismiss(window, cx);
        act(self, text, window, cx);
    }

    pub fn open_settings(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        // The first page is what the button means, not a page that was asked for.
        if page == Page::Appearance && self.unpark_named("Settings", window, cx) {
            return;
        }
        let project = self.project.clone();
        let view = cx.new(|cx| SettingsView::new(project, page, window, cx));
        let subscription = cx.subscribe_in(&view, window, |this, _, event, window, cx| {
            this.dismiss(window, cx);
            match event {
                SettingsEvent::Edit(path) => {
                    if !path.exists() {
                        crate::settings::Settings::change(cx, |_| {});
                    }
                    this.open_path(path, None, false, window, cx);
                }
                SettingsEvent::Install(program, version) => this.install_tool(program.clone(), version.clone(), window, cx),
                SettingsEvent::Versions(program) => this.pick_tool_version(program.clone(), window, cx),
                SettingsEvent::Close => {}
            }
        });
        let focus = view.read(cx).focus.clone();
        self.set_overlay(Overlay::Settings(view), focus, vec![subscription], window, cx);
    }

    pub fn find_in_files(&mut self, mask: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.project.read(cx).index.is_none() {
            return self.show_toast("Open a folder to search its files".into(), false, cx);
        }
        let initial = self.active_editor().map(|e| e.read(cx).selected_text(cx)).filter(|t| !t.contains('\n')).unwrap_or_default();
        if initial.is_empty() && mask.is_none() && self.unpark_named("Find in Files", window, cx) {
            return;
        }
        let dialog = FindDialog::new(self.project.clone(), &initial, mask, window, cx);
        let subscription = cx.subscribe_in(&dialog, window, |this, _, event, window, cx| {
            this.dismiss(window, cx);
            match event {
                FindEvent::Open(path, at) => this.open_path(path, Some(*at), true, window, cx),
                FindEvent::Pin(title, hits) => {
                    this.find.update(cx, |f, cx| f.show(title.clone(), hits.clone(), cx));
                    this.show_tool(Tool::Find, cx);
                }
                FindEvent::Close => {}
            }
        });
        let focus = dialog.read(cx).query.read(cx).focus.clone();
        self.set_overlay(Overlay::Find(dialog), focus, vec![subscription], window, cx);
    }

    fn find_in_editor(&mut self, replacing: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else { return };
        let bar = FindBar::new(editor.clone(), replacing, window, cx);
        cx.subscribe_in(&bar, window, move |this, _, _: &FindBarClosed, window, cx| {
            this.panes.iter_mut().for_each(|p| p.find = None);
            let focus = editor.read(cx).focus.clone();
            window.focus(&focus, cx);
            cx.notify();
        })
        .detach();
        let focus = bar.read(cx).query.read(cx).focus.clone();
        window.focus(&focus, cx);
        self.panes[self.pane].find = Some(bar);
        cx.notify();
    }

    // ---------------------------------------------------------------- tool windows

    pub fn show_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        self.tools.show(tool);
        self.last_tool = Some(tool);
        self.save_session(cx);
        if let Tool::Plugin(id) = tool {
            self.show_plugin_panel(id, cx);
        }
        if tool == Tool::Agent {
            self.agent_waiting = false;
        }
        cx.notify();
    }

    /// Opens a tool window and focuses it; a second press minimizes it.
    pub fn toggle_tool(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        if self.tools.is_open(tool) {
            return self.put_away(tool, window, cx);
        }
        self.show_tool(tool, cx);
        let focus = match tool {
            Tool::Project => Some(self.tree.read(cx).focus.clone()),
            Tool::Commit => Some(self.commit.read(cx).message.read(cx).focus.clone()),
            // Its field is there only once an agent is chosen.
            Tool::Agent => self.agent.read(cx).chosen().is_some().then(|| self.agent.read(cx).input.read(cx).focus.clone()),
            Tool::Git => {
                self.log.update(cx, |l, cx| l.show(None, cx));
                None
            }
            Tool::Terminal => {
                if self.terminals.is_empty() {
                    self.new_terminal(None, window, cx);
                }
                self.terminals.get(self.terminal).map(|t| t.read(cx).focus.clone())
            }
            _ => None,
        };
        if let Some(focus) = focus {
            window.focus(&focus, cx);
        }
        self.keep_keyboard(window, cx);
    }

    /// A field that is not on screen cannot pass keys on, and then no shortcut works. Looks once everything is drawn,
    /// and gives the keyboard back to the code if that happened.
    fn keep_keyboard(&self, window: &mut Window, cx: &mut Context<Self>) {
        cx.on_next_frame(window, |_, window, cx| {
            cx.notify();
            cx.on_next_frame(window, |this, window, cx| {
                if this.shown && !this.focus.contains_focused(window, cx) {
                    match &this.overlay {
                        Some(_) => {}
                        None => this.focus_code(window, cx),
                    }
                }
            });
        });
    }

    pub fn agent_needs_you(&mut self, cx: &mut Context<Self>) {
        self.agent_waiting = !self.tools.is_open(Tool::Agent);
        self.call(cx);
        cx.notify();
    }

    fn watch_terminal(&mut self, terminal: &Entity<Terminal>, window: &mut Window, cx: &mut Context<Self>) {
        cx.subscribe_in(terminal, window, |this, _, event, window, cx| {
            if let TerminalEvent::Open(path, line) = event {
                this.open_path(path, Some(Position { line: *line, column: 0 }), true, window, cx);
            }
            if !this.shown && !this.calls && terminal_ended(this, cx) {
                this.call(cx);
            }
            cx.notify();
        })
        .detach();
    }

    pub fn new_terminal(&mut self, folder: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.project.read(cx).root.clone();
        let cwd = folder.or(root).or_else(|| std::env::var_os("HOME").map(PathBuf::from)).unwrap_or_else(|| "/".into());
        let title = cwd.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "Terminal".into());
        match Terminal::open(title, None, &cwd, cx) {
            Ok(terminal) => {
                self.watch_terminal(&terminal, window, cx);
                let focus = terminal.read(cx).focus.clone();
                self.terminals.push(terminal);
                self.terminal = self.terminals.len() - 1;
                self.show_tool(Tool::Terminal, cx);
                window.focus(&focus, cx);
            }
            Err(error) => self.show_toast(format!("Could not start a shell: {error:#}"), true, cx),
        }
    }
}
