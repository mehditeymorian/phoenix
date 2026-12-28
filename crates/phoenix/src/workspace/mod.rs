//! The window: editors in the middle, tool windows around them, popups above.
//! `navigate` holds the commands, `view` draws.
mod git;
mod navigate;
mod view;

use crate::agent::AgentPanel;
use crate::dialogs::{FindBar, FindBarClosed, FindDialog, FindEvent, Page, SettingsEvent, SettingsView};
use crate::diff::{DiffEvent, DiffView};
use crate::editor::{Editor, EditorEvent, Mode};
use crate::log_panel::LogPanel;
use crate::panels::*;
use crate::picker::{Dismissed, Picker, Source};
use crate::project::{Project, ProjectEvent};
use crate::terminal::{Terminal, TerminalEvent};
use crate::tree::Tree;
use gpui::*;
use phoenix_core::lsp::Position;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Project,
    Commit,
    Structure,
    Agent,
    Find,
    Run,
    Debug,
    Problems,
    Git,
    Terminal,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dock {
    Left,
    Right,
    Bottom,
}

impl Tool {
    pub fn dock(self) -> Dock {
        match self {
            Tool::Project | Tool::Commit | Tool::Structure => Dock::Left,
            Tool::Agent => Dock::Right,
            _ => Dock::Bottom,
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
    Prompt(Prompt),
    Menu(Point<Pixels>, Vec<MenuItem>),
}

pub struct Workspace {
    pub project: Entity<Project>,
    pub panes: Vec<Pane>,
    pub pane: usize,
    left: Option<Tool>,
    right: Option<Tool>,
    bottom: Option<Tool>,
    left_width: f32,
    right_width: f32,
    bottom_height: f32,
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
    return_focus: Option<FocusHandle>,
    toast: Option<(String, bool)>,
    toast_timer: Task<()>,
    history: Vec<(PathBuf, Position)>,
    history_at: usize,
    pub recent: Vec<PathBuf>,
    closed: Vec<PathBuf>,
    shift_down: Option<Instant>,
    shift_tap: Option<Instant>,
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
        let has_root = root.is_some();
        let project = cx.new(|cx| Project::new(root, cx));
        let weak = cx.entity().downgrade();
        cx.subscribe_in(&project, window, Self::on_project_event).detach();
        cx.observe(&project, |_, _, cx| cx.notify()).detach();
        cx.observe_window_activation(window, |this, window, cx| {
            // Leaving the app saves, as the IDE this is modelled on does.
            if !window.is_window_active() {
                this.save_everything(cx);
            }
        })
        .detach();
        cx.on_release(|this, cx| this.project.update(cx, |p, _| p.close())).detach();
        Self {
            tree: cx.new(|cx| Tree::new(project.clone(), weak.clone(), cx)),
            commit: cx.new(|cx| CommitPanel::new(project.clone(), weak.clone(), window, cx)),
            structure: cx.new(|_| StructurePanel::new(weak.clone())),
            find: cx.new(|_| FindPanel::new(project.clone(), weak.clone())),
            problems: cx.new(|cx| ProblemsPanel::new(project.clone(), weak.clone(), cx)),
            log: cx.new(|cx| LogPanel::new(project.clone(), weak.clone(), window, cx)),
            debug: cx.new(|cx| DebugPanel::new(project.clone(), window, cx)),
            agent: cx.new(|cx| AgentPanel::new(project.clone(), weak.clone(), window, cx)),
            project,
            panes: vec![Pane::default()],
            pane: 0,
            left: has_root.then_some(Tool::Project),
            right: None,
            bottom: None,
            left_width: 270.,
            right_width: 380.,
            bottom_height: 270.,
            terminals: Vec::new(),
            terminal: 0,
            runs: Vec::new(),
            run: 0,
            overlay: None,
            return_focus: None,
            toast: None,
            toast_timer: Task::ready(()),
            history: Vec::new(),
            history_at: 0,
            recent: Vec::new(),
            closed: Vec::new(),
            shift_down: None,
            shift_tap: None,
            agent_waiting: false,
            focus: cx.focus_handle(),
        }
    }

    fn on_project_event(&mut self, _: &Entity<Project>, event: &ProjectEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            ProjectEvent::Error(text) => self.show_toast(text.clone(), true, cx),
            ProjectEvent::Notice(text) => self.show_toast(text.clone(), false, cx),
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
        self.toast_timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(if error { 9 } else { 4 })).await;
            let _ = this.update(cx, |this, cx| {
                this.toast = None;
                cx.notify();
            });
        });
        cx.notify();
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
        if let Some(editor) = self.show_file(path, preview, window, cx) {
            if let Some(at) = at {
                editor.update(cx, |e, cx| e.go_to(at, cx));
            }
            let focus = editor.read(cx).focus.clone();
            window.focus(&focus, cx);
            self.remember(cx);
        }
    }

    /// Shows a file without taking the keyboard, for walking the project tree.
    pub fn preview_path(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.show_file(path, true, window, cx);
    }

    fn show_file(&mut self, path: &Path, preview: bool, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<Editor>> {
        let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        self.recent.retain(|p| *p != path);
        self.recent.insert(0, path.clone());
        self.recent.truncate(60);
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
                for tab in self.panes.iter_mut().flat_map(|p| &mut p.tabs) {
                    if let Tab::Editor { editor: e, preview, .. } = tab
                        && e == editor
                        && editor.read(cx).buffer.read(cx).is_dirty()
                    {
                        *preview = false;
                    }
                }
            }
            EditorEvent::Moved => self.focus_changed(cx),
            EditorEvent::ToggleBreakpoint(line) => {
                if let Some(path) = path {
                    self.project.update(cx, |p, cx| p.toggle_breakpoint(&path, *line, cx));
                    editor.update(cx, |_, cx| cx.notify());
                }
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
            self.panes.remove(pane);
            self.pane = 0;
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
        self.overlay = Some((overlay, subscriptions));
        window.focus(&focus, cx);
        cx.notify();
    }

    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.take().is_some() {
            let focus = self.return_focus.take().or_else(|| self.active_tab().map(|t| t.focus(cx))).unwrap_or(self.focus.clone());
            window.focus(&focus, cx);
            cx.notify();
        }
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
        let project = self.project.clone();
        let view = cx.new(|cx| SettingsView::new(project, page, cx));
        let subscription = cx.subscribe_in(&view, window, |this, _, event, window, cx| {
            this.dismiss(window, cx);
            if let SettingsEvent::Edit(path) = event {
                if !path.exists() {
                    crate::settings::Settings::change(cx, |_| {});
                }
                this.open_path(path, None, false, window, cx);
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

    fn slot(&mut self, dock: Dock) -> &mut Option<Tool> {
        match dock {
            Dock::Left => &mut self.left,
            Dock::Right => &mut self.right,
            Dock::Bottom => &mut self.bottom,
        }
    }

    pub fn show_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        *self.slot(tool.dock()) = Some(tool);
        if tool == Tool::Agent {
            self.agent_waiting = false;
        }
        cx.notify();
    }

    /// Opens a tool window and focuses it; a second press closes it.
    pub fn toggle_tool(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        if *self.slot(tool.dock()) == Some(tool) {
            *self.slot(tool.dock()) = None;
            let focus = self.active_tab().map(|t| t.focus(cx)).unwrap_or(self.focus.clone());
            window.focus(&focus, cx);
            return cx.notify();
        }
        self.show_tool(tool, cx);
        let focus = match tool {
            Tool::Project => Some(self.tree.read(cx).focus.clone()),
            Tool::Commit => Some(self.commit.read(cx).message.read(cx).focus.clone()),
            Tool::Agent => Some(self.agent.read(cx).input.read(cx).focus.clone()),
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
    }

    pub fn agent_needs_you(&mut self, cx: &mut Context<Self>) {
        self.agent_waiting = self.right != Some(Tool::Agent);
        cx.notify();
    }

    fn watch_terminal(&mut self, terminal: &Entity<Terminal>, window: &mut Window, cx: &mut Context<Self>) {
        cx.subscribe_in(terminal, window, |this, _, event, window, cx| {
            if let TerminalEvent::Open(path, line) = event {
                this.open_path(path, Some(Position { line: *line, column: 0 }), true, window, cx);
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
