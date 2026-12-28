//! Draws the window: title bar, stripes of tool buttons, islands, status bar and popups.
use super::*;
use gpui::prelude::FluentBuilder as _;
use crate::assets::CODE_FONT;
use crate::editor;
use crate::keymap::*;
use crate::settings::recent_projects;
use crate::theme::Theme;
use crate::ui::*;
use phoenix_core::lsp::{Severity, Status};
use phoenix_core::usage;

use super::layout::Dock;

#[derive(Clone, Copy)]
struct Divider(Dock);
/// The border between two windows on one side.
#[derive(Clone, Copy)]
struct ShareDrag(Dock);
/// The border after part `at` of a split, found by following `path` from the top.
#[derive(Clone)]
struct GridDrag {
    path: Vec<usize>,
    at: usize,
}
#[derive(Clone, Copy)]
struct ToolDrag(Tool);
#[derive(Clone, Copy)]
struct RoomDrag(usize);
#[derive(Clone)]
struct TabDrag {
    from: (usize, usize),
    label: SharedString,
}

/// What follows the pointer while something is dragged.
struct Chip(SharedString);
impl Render for Chip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        div().px(px(9.)).py(px(4.)).rounded(px(7.)).bg(theme.popup).border_1().border_color(theme.accent).text_size(px(12.5)).text_color(theme.text).font_family(crate::assets::UI_FONT).child(self.0.clone())
    }
}

pub(super) const STRIPES: [(Tool, &str, &str); 11] = [
    (Tool::Project, "folder", "Project"),
    (Tool::Commit, "commit", "Commit"),
    (Tool::Structure, "structure", "Structure"),
    (Tool::Find, "search", "Find"),
    (Tool::Run, "play", "Run"),
    (Tool::Debug, "bug", "Debug"),
    (Tool::Problems, "problems", "Problems"),
    (Tool::Git, "branch", "Git Log"),
    (Tool::Terminal, "terminal", "Terminal"),
    (Tool::Agent, "agent", "Agent"),
    (Tool::Database, "database", "Database"),
];

impl Workspace {
    fn action_for(tool: Tool) -> Box<dyn Action> {
        match tool {
            Tool::Project => Box::new(ProjectTool),
            Tool::Commit => Box::new(CommitTool),
            Tool::Structure => Box::new(StructureTool),
            Tool::Find => Box::new(FindTool),
            Tool::Run => Box::new(RunTool),
            Tool::Debug => Box::new(DebugTool),
            Tool::Problems => Box::new(ProblemsTool),
            Tool::Git => Box::new(GitTool),
            Tool::Terminal => Box::new(TerminalTool),
            Tool::Agent => Box::new(AgentTool),
            Tool::Database => Box::new(DatabaseTool),
            Tool::Plugin(_) => Box::new(gpui::NoAction {}),
        }
    }

    fn stripe_button(&self, tool: Tool, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::of(cx).clone();
        let Some((_, glyph, name)) = self.all_tools(cx).into_iter().find(|s| s.0 == tool) else { return div().into_any_element() };
        let (title, chip) = (name.clone(), name.clone());
        let open = self.tools.is_open(tool);
        let keys = crate::dialogs::shortcut(&*Self::action_for(tool), cx).unwrap_or_default();
        let project = self.project.read(cx);
        let busy = match tool {
            Tool::Run => self.runs.iter().any(|r| r.read(cx).is_running()),
            Tool::Debug => project.debug.is_some(),
            Tool::Agent => self.agent_waiting,
            Tool::Problems => project.diagnostics.values().flatten().any(|d| d.severity == Severity::Error),
            _ => false,
        };
        let dot = if tool == Tool::Problems { theme.error } else if tool == Tool::Agent { theme.accent } else { theme.added };
        div()
            .id(name)
            .relative()
            .size(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .cursor_pointer()
            .when(open, |d| d.bg(theme.accent))
            .when(!open, |d| d.hover(|s| s.bg(theme.hover)))
            .tooltip(move |_, cx| tooltip(format!("{title}  {keys}").into(), cx))
            .child(icon(&glyph, if open { theme.on_accent } else { theme.muted }).size(px(18.)))
            .when(busy, |d| d.child(div().absolute().top(px(4.)).right(px(4.)).size(px(7.)).rounded_full().bg(dot).border_1().border_color(theme.frame)))
            .on_click(cx.listener(move |this, _, window, cx| this.toggle_tool(tool, window, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, event: &MouseDownEvent, window, cx| this.tool_menu(tool, event.position, window, cx)))
            .on_drag(ToolDrag(tool), move |_, _, _, cx| {
                let chip = chip.clone();
                cx.new(|_| Chip(chip))
            })
            .into_any_element()
    }

    fn tool_menu(&mut self, tool: Tool, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.tools.place(tool);
        let mut items: Vec<MenuItem> = Place::ALL
            .into_iter()
            .map(|place| {
                let mark = if place == now { "\u{2713}  " } else { "      " };
                MenuItem::new(format!("{mark}{}", place.name()), move |w, _, cx| w.move_tool(tool, place, cx))
            })
            .collect();
        items.push(MenuItem::separator());
        let wide = self.tools.wide;
        items.push(MenuItem::new(if wide { "Bottom windows between the sides" } else { "Bottom windows across the full width" }, move |w, _, cx| {
            w.tools.wide = !wide;
            w.save_session(cx);
            cx.notify();
        }));
        self.show_menu(at, items, window, cx);
    }

    fn move_tool(&mut self, tool: Tool, place: Place, cx: &mut Context<Self>) {
        self.tools.move_to(tool, place);
        self.save_session(cx);
        cx.notify();
    }

    /// One group of tool buttons. While a tool is dragged, empty groups show where it can go.
    fn tool_group(&self, place: Place, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::of(cx).clone();
        let tools: Vec<Tool> = self.all_tools(cx).into_iter().map(|s| s.0).filter(|t| self.tools.place(*t) == place).collect();
        let dragging = cx.has_active_drag();
        let accent = theme.accent;
        div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.))
            .rounded(px(8.))
            .when(tools.is_empty() && dragging, |d| d.child(div().size(px(30.)).rounded(px(8.)).border_1().border_dashed().border_color(theme.faint)))
            .drag_over::<ToolDrag>(move |s, _, _, _| s.bg(accent.opacity(0.18)))
            .on_drop(cx.listener(move |this, drag: &ToolDrag, _, cx| this.move_tool(drag.0, place, cx)))
            .children(tools.into_iter().map(|t| self.stripe_button(t, cx)))
            .into_any_element()
    }

    /// The windows on one side: none, one, or two sharing it.
    fn dock(&self, dock: Dock, cx: &mut Context<Self>) -> Option<Div> {
        let tools = self.tools.on(dock);
        let down = dock != Dock::Bottom;
        let base = div().relative().flex().size_full().when(down, |d| d.flex_col());
        let fill = |d: Div| if down { d.w_full().min_h(px(0.)) } else { d.h_full().min_w(px(0.)) };
        match tools[..] {
            [] => None,
            [one] => Some(base.child(fill(self.island(one, cx)).flex_1())),
            [first, second, ..] => {
                let share = self.tools.share[dock as usize];
                let bar = div().id(("share", dock as usize)).flex_none().on_drag(ShareDrag(dock), |_, _, _, cx| cx.new(|_| NoDrag));
                let bar = if down { bar.h(px(6.)).w_full().cursor(CursorStyle::ResizeUpDown) } else { bar.w(px(6.)).h_full().cursor(CursorStyle::ResizeLeftRight) };
                Some(
                    base.child(fill(self.island(first, cx)).flex_basis(relative(share)).flex_shrink(1.))
                        .child(bar)
                        .child(fill(self.island(second, cx)).flex_basis(relative(1. - share)).flex_shrink(1.))
                        .on_drag_move(cx.listener(move |this, event: &DragMoveEvent<ShareDrag>, _, cx| {
                            if event.drag(cx).0 == dock {
                                let (at, b) = (event.event.position, event.bounds);
                                if !b.contains(&at) {
                                    return;
                                }
                                let share = if down { (at.y - b.top()) / b.size.height } else { (at.x - b.left()) / b.size.width };
                                this.tools.share[dock as usize] = share.clamp(0.15, 0.85);
                                cx.notify();
                            }
                        })),
                )
            }
        }
    }

    /// Editor panes, split as the grid says.
    fn render_grid(&self, node: &Node, path: Vec<usize>, cx: &mut Context<Self>) -> AnyElement {
        let Node::Split { down, parts } = node else {
            let Node::Pane(i) = node else { unreachable!() };
            return self.render_pane(*i, cx).size_full().into_any_element();
        };
        let down = *down;
        let total: f32 = parts.iter().map(|p| p.0).sum();
        let mut children: Vec<AnyElement> = Vec::new();
        for (i, (weight, part)) in parts.iter().enumerate() {
            let mut inner = path.clone();
            inner.push(i);
            let cell = div().flex_basis(relative(weight / total)).flex_shrink(1.).flex_grow(1.).min_w(px(0.)).min_h(px(0.)).child(self.render_grid(part, inner, cx));
            children.push(if down { cell.w_full() } else { cell.h_full() }.into_any_element());
            if i + 1 < parts.len() {
                let id: SharedString = format!("grid-{path:?}-{i}").into();
                let bar = div().id(id).flex_none().on_drag(GridDrag { path: path.clone(), at: i }, |_, _, _, cx| cx.new(|_| NoDrag));
                children.push(if down { bar.h(px(6.)).w_full().cursor(CursorStyle::ResizeUpDown) } else { bar.w(px(6.)).h_full().cursor(CursorStyle::ResizeLeftRight) }.into_any_element());
            }
        }
        div()
            .size_full()
            .flex()
            .when(down, |d| d.flex_col())
            .children(children)
            .on_drag_move(cx.listener(move |this, event: &DragMoveEvent<GridDrag>, _, cx| {
                let drag = event.drag(cx).clone();
                if drag.path != path {
                    return;
                }
                let (at, b) = (event.event.position, event.bounds);
                let share = if down { (at.y - b.top()) / b.size.height } else { (at.x - b.left()) / b.size.width };
                this.grid.resize(&drag.path, drag.at, share);
                cx.notify();
            }))
            .into_any_element()
    }

    /// While a tab is dragged over a pane: drop in the middle to move it there, near an edge to split.
    fn drop_zones(&self, pane: usize, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        let accent = Theme::of(cx).accent;
        let zone = |id: usize| div().id(("zone", pane * 10 + id)).absolute().rounded(px(8.)).drag_over::<TabDrag>(move |s, _, _, _| s.bg(accent.opacity(0.2)));
        let weak = cx.entity().downgrade();
        let split = |down: bool, before: bool| {
            let weak = weak.clone();
            move |drag: &TabDrag, window: &mut Window, cx: &mut App| {
                let _ = weak.update(cx, |this, cx| this.split_with_tab(drag.from, pane, down, before, window, cx));
            }
        };
        vec![
            zone(0).left(relative(0.22)).right(relative(0.22)).top(relative(0.24)).bottom(relative(0.24)).on_drop(cx.listener(move |this, drag: &TabDrag, window, cx| this.move_tab(drag.from, pane, None, window, cx))),
            zone(1).left_0().top_0().bottom_0().w(relative(0.22)).on_drop(split(false, true)),
            zone(2).right_0().top_0().bottom_0().w(relative(0.22)).on_drop(split(false, false)),
            zone(3).top_0().left(relative(0.22)).right(relative(0.22)).h(relative(0.24)).on_drop(split(true, true)),
            zone(4).bottom_0().left(relative(0.22)).right(relative(0.22)).h(relative(0.24)).on_drop(split(true, false)),
        ]
    }

    fn title_bar(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = Theme::of(cx).clone();
        let project = self.project.read(cx);
        let quiet = project.root.is_none();
        let git = project.git.clone();
        let has_repo = project.repo.is_some();
        let run = project.run.clone();
        let debuggable = run.as_ref().is_some_and(|r| project.can_debug(r));
        let measurable = run.as_ref().is_some_and(|r| self.can_profile(r, cx));
        let running = project.debug.is_some() || self.runs.get(self.run).is_some_and(|r| r.read(cx).is_running());
        let widget = |id: &'static str| {
            div().id(id).h(px(28.)).px(px(8.)).flex().flex_none().items_center().gap(px(6.)).rounded(px(7.)).cursor_pointer().text_size(px(13.)).hover(|s| s.bg(theme.hover))
        };
        let left = if cfg!(target_os = "macos") && !window.is_fullscreen() { 78. } else { 10. };
        div()
            .id("title")
            .h(px(40.))
            .flex_none()
            .pl(px(left))
            .pr(px(8.))
            .flex()
            .items_center()
            .gap(px(4.))
            .on_mouse_down(MouseButton::Left, |event: &MouseDownEvent, window, _| {
                if event.click_count == 2 { window.titlebar_double_click() } else { window.start_window_move() }
            })
            .children(self.project_tabs(quiet, cx))
            .when(has_repo, |d| {
                let sync = [(git.ahead, "push"), (git.behind, "pull")].into_iter().filter(|(n, _)| *n > 0);
                d.child(
                    widget("branch")
                        .child(small_icon("branch", theme.muted))
                        .child(div().max_w(px(240.)).truncate().child(git.branch.clone()))
                        .children(sync.map(|(n, glyph)| div().flex().items_center().text_size(px(11.)).text_color(theme.accent).child(small_icon(glyph, theme.accent).size(px(10.))).child(n.to_string())).collect::<Vec<_>>())
                        .child(small_icon("down", theme.muted).size(px(11.)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, window, cx| this.branches(window, cx))),
                )
            })
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .when(!quiet, |d| d.child(
                        widget("run-config")
                            .child(div().max_w(px(220.)).truncate().child(run.as_ref().map_or("Choose what to run".to_string(), |r| r.name.clone())))
                            .child(small_icon("down", theme.muted).size(px(11.)))
                            .on_click(cx.listener(|this, _, window, cx| this.choose_run(window, cx))),
                    ))
                    .when(run.is_some(), |d| {
                        d.child(icon_button("run", "play", "Run", cx).child(div().absolute().child(icon("play", theme.added))).on_click(cx.listener(|this, _, window, cx| this.run_selected(false, window, cx))))
                    })
                    .when(debuggable, |d| d.child(icon_button("debug", "bug", "Debug", cx).on_click(cx.listener(|this, _, window, cx| this.run_selected(true, window, cx)))))
                    .when(measurable, |d| d.child(icon_button("profile", "gauge", "Profile", cx).on_click(cx.listener(|this, _, window, cx| this.profile_selected(window, cx)))))
                    .when(running, |d| d.child(icon_button("stop-run", "stop", "Stop", cx).child(div().absolute().child(icon("stop", theme.error))).on_click(cx.listener(|this, _, _, cx| this.stop_run(cx)))))
                    .child(div().w(px(10.)))
                    .child(icon_button("search", "search", "Search Everywhere (Shift twice)", cx).on_click(cx.listener(|this, _, window, cx| this.search_everywhere(0, window, cx))))
                    .child(icon_button("settings", "settings", "Settings", cx).on_click(cx.listener(|this, _, window, cx| this.open_settings(Page::Appearance, window, cx)))),
            )
    }

    /// The projects of this window. One alone looks like a title; more are tabs.
    fn project_tabs(&self, quiet: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = Theme::of(cx).clone();
        struct Shown {
            name: String,
            parent: String,
            path: String,
            front: bool,
            calls: bool,
        }
        let shown: Vec<Shown> = match self.shell.as_ref().and_then(|s| s.upgrade()) {
            Some(shell) => {
                let shell = shell.read(cx);
                (0..shell.rooms.len())
                    .map(|i| {
                        let (name, parent) = shell.name(i);
                        let front = i == shell.active;
                        let calls = !front && shell.rooms[i].workspace.as_ref().is_some_and(|w| w.read(cx).calls);
                        let path = shell.rooms[i].root.as_ref().map(|r| crate::projects::short_path(r)).unwrap_or_default();
                        Shown { name, parent, path, front, calls }
                    })
                    .collect()
            }
            None => Vec::new(),
        };
        let many = shown.len() > 1;
        let tabs = shown.into_iter().enumerate().map(|(i, tab)| {
            let (front, label, tip) = (tab.front, SharedString::from(tab.name.clone()), tab.path);
            div()
                .id(("room", i))
                .h(px(28.))
                .pl(px(6.))
                .pr(px(8.))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(7.))
                .rounded(px(7.))
                .cursor_pointer()
                .text_size(px(13.))
                .when(front && many, |d| d.bg(theme.selected))
                .when(!front, |d| d.text_color(theme.muted))
                .when(!(front && many), |d| d.hover(|s| s.bg(theme.hover)))
                .child(project_badge(&tab.name, 18., cx).when(!front, |d| d.opacity(0.75)))
                .child(div().max_w(px(170.)).truncate().when(front, |d| d.font_weight(FontWeight::SEMIBOLD)).child(tab.name))
                .when(!tab.parent.is_empty(), |d| d.child(div().max_w(px(90.)).truncate().text_size(px(11.5)).text_color(theme.faint).child(tab.parent)))
                .when(tab.calls, |d| d.child(div().size(px(7.)).rounded_full().bg(theme.accent)))
                .when(front, |d| d.child(small_icon("down", theme.muted).size(px(11.))))
                .when(!tip.is_empty(), |d| d.tooltip(move |_, cx| tooltip(tip.clone().into(), cx)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Middle, cx.listener(move |this, _, window, cx| this.with_shell(window, cx, move |s, window, cx| s.close(i, window, cx))))
                .on_mouse_down(MouseButton::Right, cx.listener(move |this, event: &MouseDownEvent, window, cx| this.project_menu(i, event.position, window, cx)))
                .on_drag(RoomDrag(i), move |_, _, _, cx| {
                    let label = label.clone();
                    cx.new(|_| Chip(label))
                })
                .drag_over::<RoomDrag>(|s, _, _, _| s.opacity(0.6))
                .on_drop(cx.listener(move |this, drag: &RoomDrag, window, cx| {
                    let from = drag.0;
                    this.with_shell(window, cx, move |s, _, cx| s.move_room(from, i, cx))
                }))
                .on_click(cx.listener(move |this, _, window, cx| if front { this.show_projects(window, cx) } else { this.with_shell(window, cx, move |s, window, cx| s.show(i, Vec::new(), window, cx)) }))
                .into_any_element()
        });
        let tabs: Vec<AnyElement> = tabs.collect();
        let row = div().id("rooms").min_w(px(0.)).flex_shrink(1.).flex().items_center().gap(px(2.)).overflow_x_scroll().children(tabs).into_any_element();
        let mut out = vec![row];
        if !quiet {
            out.push(icon_button("open-project", "plus", "Open another project", cx).size(px(24.)).on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).on_click(cx.listener(|this, _, window, cx| this.show_projects(window, cx))).into_any_element());
        }
        if many {
            out.push(div().w(px(1.)).h(px(16.)).mx(px(3.)).flex_none().bg(theme.border).into_any_element());
        }
        out
    }

    fn project_menu(&mut self, at: usize, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shell) = self.shell.as_ref().and_then(|s| s.upgrade()) else { return };
        let (count, root) = { let s = shell.read(cx); (s.rooms.len(), s.rooms.get(at).and_then(|r| r.root.clone())) };
        let mut items = vec![MenuItem::new("Close project", move |w, window, cx| w.with_shell(window, cx, move |s, window, cx| s.close(at, window, cx)))];
        if count > 1 {
            items.push(MenuItem::new("Close other projects", move |w, window, cx| w.with_shell(window, cx, move |s, window, cx| {
                s.show(at, Vec::new(), window, cx);
                (0..s.rooms.len()).rev().filter(|i| *i != at).collect::<Vec<_>>().into_iter().for_each(|i| s.close(i, window, cx));
            })));
            if root.is_some() {
                items.push(MenuItem::new("Move to a window of its own", move |w, window, cx| w.with_shell(window, cx, move |s, window, cx| s.detach(at, window, cx))));
            }
        }
        if let Some(root) = root {
            items.push(MenuItem::separator());
            let full = root.to_string_lossy().to_string();
            items.push(MenuItem::new("Copy path", move |_, _, cx| cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(full.clone()))));
            items.push(MenuItem::new(if cfg!(target_os = "macos") { "Reveal in Finder" } else { "Show in file manager" }, move |_, _, cx| cx.reveal_path(&root)));
        }
        self.show_menu(position, items, window, cx);
    }

    fn tab_bar(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = Theme::of(cx).clone();
        let pane = &self.panes[index];
        let focused = index == self.pane;
        let project = self.project.read(cx);
        let git: std::collections::HashMap<PathBuf, _> = match &project.repo {
            Some(repo) => project.git.changes.iter().map(|c| (repo.root.join(&c.path), c.kind)).collect(),
            None => Default::default(),
        };
        let packs = project.packs.clone();
        let tabs = pane.tabs.iter().enumerate().map(|(i, tab)| {
            let on = i == pane.active;
            let path = tab.path(cx);
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            // Two open files with one name also show their folder.
            let twin = pane.tabs.iter().enumerate().any(|(j, t)| j != i && t.path(cx).file_name() == path.file_name() && matches!((t, tab), (Tab::Editor { .. }, Tab::Editor { .. })));
            let folder = twin.then(|| path.parent().and_then(|p| p.file_name()).map(|n| format!("{}/", n.to_string_lossy()))).flatten().unwrap_or_default();
            let (label, preview, dirty, badge) = match tab {
                Tab::Editor { editor, preview, .. } => (format!("{folder}{name}"), *preview, editor.read(cx).buffer.read(cx).is_dirty(), file_badge(packs.for_path(&path).as_deref(), cx)),
                Tab::Diff(diff) => (diff.read(cx).title.clone(), false, false, small_icon("split", theme.muted).into_any_element()),
                Tab::View(view) => (view.title.to_string(), false, false, small_icon(view.icon, theme.muted).into_any_element()),
            };
            let color = git.get(&path).map_or(theme.text, |k| theme.change(*k));
            let full = project.relative(&path);
            div()
                .id(("tab", index * 1000 + i))
                .group("tab")
                .h(px(28.))
                .pl(px(8.))
                .pr(px(4.))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .rounded(px(7.))
                .cursor_pointer()
                .text_size(px(13.))
                .text_color(if on { color } else { color.opacity(0.8) })
                .when(on, |d| d.bg(if focused { theme.selected } else { theme.hover }))
                .when(!on, |d| d.hover(|s| s.bg(theme.hover)))
                .when(preview, |d| d.italic())
                .on_drag(TabDrag { from: (index, i), label: label.clone().into() }, |drag, _, _, cx| {
                    let label = drag.label.clone();
                    cx.new(|_| Chip(label))
                })
                .drag_over::<TabDrag>(move |s, _, _, _| s.border_l_2().border_color(theme.accent))
                .on_drop(cx.listener(move |this, drag: &TabDrag, window, cx| {
                    cx.stop_propagation();
                    this.move_tab(drag.from, index, Some(i), window, cx)
                }))
                .on_mouse_down(MouseButton::Right, cx.listener(move |this, event: &MouseDownEvent, window, cx| this.tab_menu(index, i, event.position, window, cx)))
                .tooltip(move |_, cx| tooltip(full.clone().into(), cx))
                .child(badge)
                .child(label)
                .child(
                    div()
                        .id(("close", index * 1000 + i))
                        .size(px(16.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.))
                        .hover(|s| s.bg(theme.hover))
                        .child(if dirty { div().size(px(6.)).rounded_full().bg(theme.accent).into_any_element() } else { small_icon("close", theme.muted).size(px(11.)).when(!on, |s| s.opacity(0.45)).into_any_element() })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_tab(index, i, window, cx)
                        })),
                )
                .on_mouse_down(MouseButton::Middle, cx.listener(move |this, _, window, cx| this.close_tab(index, i, window, cx)))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if event.click_count() == 2 {
                        // Twice keeps a preview tab; on a kept one it gives the editor the whole window.
                        match this.panes[index].tabs.get_mut(i) {
                            Some(Tab::Editor { preview, .. }) if *preview => *preview = false,
                            _ => this.tools.hide_all(),
                        }
                    }
                    this.select_tab(index, i, window, cx)
                }))
        });
        let tabs: Vec<_> = tabs.collect();
        div()
            .id(("tabs", index))
            .h(px(38.))
            .flex_none()
            .px(px(6.))
            .flex()
            .items_center()
            .gap(px(2.))
            .overflow_x_scroll()
            .border_b_1()
            .border_color(theme.border)
            .on_drop(cx.listener(move |this, drag: &TabDrag, window, cx| this.move_tab(drag.from, index, None, window, cx)))
            .children(tabs)
    }

    fn tab_menu(&mut self, pane: usize, at: usize, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.select_tab(pane, at, window, cx);
        let Some(tab) = self.panes[pane].tabs.get(at).cloned() else { return };
        let is_file = matches!(tab, Tab::Editor { .. });
        let mut items = vec![
            MenuItem::new("Close", move |w, window, cx| w.close_tab(pane, at, window, cx)),
            MenuItem::new("Close others", move |w, window, cx| (0..w.panes[pane].tabs.len()).rev().filter(|i| *i != at).for_each(|i| w.close_tab(pane, i, window, cx))),
            MenuItem::separator(),
            MenuItem::new("Move right", move |w, window, cx| w.split_with_tab((pane, at), pane, false, false, window, cx)),
            MenuItem::new("Move down", move |w, window, cx| w.split_with_tab((pane, at), pane, true, false, window, cx)),
        ];
        if self.panes.len() > 1 {
            let next = (pane + 1) % self.panes.len();
            items.push(MenuItem::new("Move to the next split", move |w, window, cx| w.move_tab((pane, at), next, None, window, cx)));
            items.push(MenuItem::new("Join all splits", |w, window, cx| w.unsplit(window, cx)));
        }
        if is_file {
            items.push(MenuItem::new("Move to a new window", |w, window, cx| w.new_window(true, window, cx)));
            items.push(MenuItem::separator());
            let path = tab.path(cx);
            let relative = self.project.read(cx).relative(&path);
            let full = path.to_string_lossy().to_string();
            items.push(MenuItem::new("Copy path", move |_, _, cx| cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(full.clone()))));
            items.push(MenuItem::new("Copy path in project", move |_, _, cx| cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(relative.clone()))));
            items.push(MenuItem::new(if cfg!(target_os = "macos") { "Reveal in Finder" } else { "Show in file manager" }, move |_, _, cx| cx.reveal_path(&path)));
        }
        self.show_menu(position, items, window, cx);
    }

    fn render_pane(&self, index: usize, cx: &mut Context<Self>) -> Div {
        let theme = Theme::of(cx).clone();
        let pane = &self.panes[index];
        let island = div().flex().flex_col().rounded(px(10.)).overflow_hidden().bg(theme.editor);
        let Some(tab) = pane.tabs.get(pane.active) else {
            return island.relative().child(self.welcome(cx)).when(cx.has_active_drag(), |d| d.children(self.drop_zones(index, cx)));
        };
        let conflict = match tab {
            Tab::Editor { editor, .. } if editor.read(cx).buffer.read(cx).conflict => Some(editor.read(cx).buffer.clone()),
            _ => None,
        };
        let banner = conflict.map(|buffer| {
            let keep = buffer.clone();
            div()
                .flex_none()
                .px(px(14.))
                .py(px(7.))
                .flex()
                .items_center()
                .gap(px(8.))
                .bg(theme.paused_bg)
                .text_size(px(13.))
                .child(div().flex_1().child("This file changed on disk while you were editing it."))
                .child(button("load", "Load from disk", false, cx).h(px(25.)).on_click(move |_, _, cx| buffer.update(cx, |b, cx| b.reload(cx))))
                .child(button("mine", "Keep mine", true, cx).h(px(25.)).on_click(cx.listener(move |_, _, _, cx| {
                    let _ = keep.update(cx, |b, cx| b.save(cx));
                })))
        });
        // A file git left with conflict markers opens as text too; point at the better way.
        let path = tab.path(cx);
        let clash = matches!(tab, Tab::Editor { .. }).then(|| {
            let project = self.project.read(cx);
            let root = &project.repo.as_ref()?.root;
            project.git.conflicts.iter().find(|c| !c.resolved && c.mergeable() && root.join(&c.path) == path).map(|c| c.path.clone())
        });
        let clash = clash.flatten().map(|path| {
            div()
                .flex_none()
                .px(px(14.))
                .py(px(7.))
                .flex()
                .items_center()
                .gap(px(8.))
                .bg(theme.removed_bg)
                .text_size(px(13.))
                .child(div().flex_1().child("This file has conflicts."))
                .child(button("resolve", "Resolve", true, cx).h(px(25.)).on_click(cx.listener(move |this, _, window, cx| this.open_merge(&path, window, cx))))
        });
        let body = match tab {
            Tab::Editor { editor, .. } => {
                let preview = self.previews.get(&editor.entity_id()).cloned();
                match preview.map(|p| (p.read(cx).shown, p)) {
                    // The document takes the keyboard in the hidden editor's place.
                    Some((Shown::Preview, p)) => div().size_full().track_focus(&editor.read(cx).focus).key_context("Preview").child(p).into_any_element(),
                    Some((Shown::Both, p)) => div()
                        .size_full()
                        .flex()
                        .child(div().flex_1().min_w(px(0.)).h_full().child(editor.clone()))
                        .child(div().w(px(1.)).h_full().flex_none().bg(theme.border))
                        .child(div().flex_1().min_w(px(0.)).h_full().child(p))
                        .into_any_element(),
                    _ => editor.clone().into_any_element(),
                }
            }
            Tab::Diff(diff) => diff.clone().into_any_element(),
            Tab::View(tab) => tab.view.clone().into_any_element(),
        };
        // Files that are documents offer the source, both, or the document.
        let shapes = matches!(tab, Tab::Editor { .. }).then(|| crate::preview::has_preview(&path)).unwrap_or(false).then(|| {
            let now = match tab {
                Tab::Editor { editor, .. } => self.previews.get(&editor.entity_id()).map_or(Shown::Source, |p| p.read(cx).shown),
                _ => Shown::Source,
            };
            let choices = [(Shown::Source, "Source"), (Shown::Both, "Both"), (Shown::Preview, "Preview")];
            div().absolute().top(px(6.)).right(px(10.)).flex().p(px(2.)).gap(px(1.)).rounded(px(8.)).bg(theme.editor).border_1().border_color(theme.border).children(choices.into_iter().enumerate().map(|(i, (shown, label))| {
                div()
                    .id(("shape", index * 10 + i))
                    .h(px(21.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .when(shown == now, |d| d.bg(theme.selected))
                    .when(shown != now, |d| d.text_color(theme.muted).hover(|s| s.bg(theme.hover)))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pane = index;
                        this.show_as(shown, cx)
                    }))
            }).collect::<Vec<_>>())
        });
        let (need, state) = match tab {
            Tab::Editor { editor, .. } => (self.suggestion(&path, cx), self.file_state(index, editor, cx)),
            _ => (None, None),
        };
        let state = state.filter(|_| pane.find.is_none());
        island
            .child(div().relative().flex_none().child(self.tab_bar(index, cx)).children(shapes))
            .children(banner)
            .children(clash)
            .children(need)
            .children(pane.find.clone())
            .child(div().flex_1().min_h(px(0.)).relative().child(body).children(state).when(cx.has_active_drag(), |d| d.children(self.drop_zones(index, cx))))
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                if this.pane != index {
                    this.pane = index;
                    cx.notify();
                }
            }))
    }

    /// Shown with no file open: the few shortcuts worth knowing, or how to begin.
    fn welcome(&self, cx: &mut Context<Self>) -> Div {
        let theme = Theme::of(cx).clone();
        let center = div().size_full().flex().flex_col().items_center().justify_center().gap(px(9.)).text_size(px(13.));
        if self.project.read(cx).root.is_none() {
            let recent = recent_projects().into_iter().take(6).enumerate().map(|(i, path)| {
                let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                let place = path.parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
                div()
                    .id(("recent", i))
                    .w(px(380.))
                    .px(px(12.))
                    .py(px(7.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.hover))
                    .child(name)
                    .child(div().text_size(px(12.)).text_color(theme.muted).truncate().child(place))
                    .on_click(cx.listener(move |this, _, window, cx| this.switch_to(path.clone(), false, window, cx)))
            }).collect::<Vec<_>>();
            return center
                .child(div().relative().size(px(64.)).children([("a", 0xff6a2b), ("b", 0xf0401f)].map(|(part, color)| {
                    svg().path(format!("icons/mark-{part}.svg")).absolute().inset_0().size(px(64.)).text_color(rgb(color))
                })))
                .child(div().pb(px(4.)).text_size(px(20.)).font_weight(FontWeight::SEMIBOLD).child("Phoenix"))
                .child(div().flex().gap(px(8.)).child(button("open-folder", "Open Folder…", true, cx).on_click(cx.listener(|this, _, window, cx| this.browse_project(window, cx)))).child(button("clone", "Clone…", false, cx).on_click(cx.listener(|this, _, window, cx| this.clone_project(window, cx)))).child(button("all-projects", "All projects", false, cx).on_click(cx.listener(|this, _, window, cx| this.show_projects(window, cx)))))
                .child(div().h(px(8.)))
                .children(recent);
        }
        let rows: [(&str, Box<dyn Action>); 5] = [
            ("Go to file", Box::new(GoToFile)),
            ("Go to type", Box::new(GoToType)),
            ("Find in files", Box::new(FindInFiles)),
            ("Recent files", Box::new(RecentFiles)),
            ("Ask the agent", Box::new(AgentTool)),
        ];
        let line = |name: &str, keys: String| {
            div().w(px(290.)).flex().justify_between().child(div().text_color(theme.muted).child(name.to_string())).child(div().font_family(CODE_FONT).text_size(px(12.)).text_color(theme.accent).child(keys))
        };
        center
            .child(line("Search everywhere", "Shift Shift".into()))
            .children(rows.into_iter().map(|(name, action)| line(name, crate::dialogs::shortcut(&*action, cx).unwrap_or_default())))
    }

    /// Tabs of terminals or program output.
    fn terminal_tabs(&self, tool: Tool, cx: &mut Context<Self>) -> Div {
        let theme = Theme::of(cx).clone();
        let is_run = tool == Tool::Run;
        let (list, active) = if is_run { (&self.runs, self.run) } else { (&self.terminals, self.terminal) };
        if list.is_empty() {
            let text = if is_run { "Run something and its output appears here." } else { "No terminal open." };
            return div().size_full().flex().flex_col().child(panel_header(if is_run { "Run" } else { "Terminal" }, cx)).child(empty(text, cx));
        }
        let tabs = list.iter().enumerate().map(|(i, t)| {
            let t = t.read(cx);
            let mark = match t.exited {
                _ if !is_run => None,
                None => Some(theme.added),
                Some(0) => Some(theme.faint),
                Some(_) => Some(theme.error),
            };
            let on = i == active;
            div()
                .id(("terminal", i))
                .h(px(26.))
                .px(px(9.))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(12.5))
                .when(on, |d| d.bg(theme.selected))
                .when(!on, |d| d.hover(|s| s.bg(theme.hover)))
                .children(mark.map(|c| div().size(px(7.)).rounded_full().bg(c)))
                .child(div().max_w(px(200.)).truncate().child(t.title.clone()))
                .child(div().id(("end", i)).child(small_icon("close", theme.faint).size(px(11.))).on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    let (list, active) = if is_run { (&mut this.runs, &mut this.run) } else { (&mut this.terminals, &mut this.terminal) };
                    list.remove(i);
                    *active = (*active).min(list.len().saturating_sub(1));
                    if list.is_empty() {
                        this.tools.hide(if is_run { Tool::Run } else { Tool::Terminal });
                    }
                    cx.notify();
                })))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if is_run { this.run = i } else { this.terminal = i }
                    let list = if is_run { &this.runs } else { &this.terminals };
                    let focus = list[i].read(cx).focus.clone();
                    window.focus(&focus, cx);
                    cx.notify();
                }))
        });
        let tabs: Vec<_> = tabs.collect();
        let current = &list[active];
        let status = current.read(cx).exited.filter(|_| is_run).map(|code| if code == 0 { "Finished".to_string() } else { format!("Exit code {code}") });
        let bar = div()
            .h(px(36.))
            .flex_none()
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(3.))
            .children(tabs)
            .when(!is_run, |d| d.child(icon_button("new-terminal", "plus", "New terminal", cx).on_click(cx.listener(|this, _, window, cx| this.new_terminal(None, window, cx)))))
            .child(div().flex_1())
            .children(status.map(|s| div().px(px(8.)).text_size(px(12.)).text_color(theme.muted).child(s)))
            .when(is_run && current.read(cx).exited.is_some_and(|c| c != 0) && self.agent.read(cx).chosen().is_some(), |d| {
                d.child(button("fix-run", "Fix with agent", false, cx).h(px(24.)).text_size(px(12.)).on_click(cx.listener(|this, _, window, cx| this.fix_run_with_agent(window, cx))))
            })
            .when(is_run, |d| {
                d.child(icon_button("again", "refresh", "Run again", cx).on_click(cx.listener(|this, _, window, cx| {
                    let title = this.runs[this.run].read(cx).title.clone();
                    let config = this.project.read(cx).runs.iter().find(|r| r.name == title).cloned();
                    if let Some(config) = config {
                        this.run_config(config, false, window, cx);
                    }
                })))
                .child(icon_button("end-run", "stop", "Stop", cx).on_click(cx.listener(|this, _, _, cx| this.stop_run(cx))))
            });
        div().size_full().flex().flex_col().child(bar).child(div().flex_1().min_h(px(0.)).px(px(12.)).pb(px(6.)).child(current.clone()))
    }

    fn tool_view(&self, tool: Tool, cx: &mut Context<Self>) -> AnyElement {
        match tool {
            Tool::Project => self.tree.clone().into_any_element(),
            Tool::Commit => self.commit.clone().into_any_element(),
            Tool::Structure => self.structure.clone().into_any_element(),
            Tool::Agent => self.agent.clone().into_any_element(),
            Tool::Database => self.data.clone().into_any_element(),
            Tool::Plugin(id) => self.plugin_panels.get(&id).cloned().map_or_else(|| div().into_any_element(), |p| p.into_any_element()),
            Tool::Find => self.find.clone().into_any_element(),
            Tool::Debug => self.debug.clone().into_any_element(),
            Tool::Problems => self.problems.clone().into_any_element(),
            Tool::Git => self.log.clone().into_any_element(),
            Tool::Run | Tool::Terminal => self.terminal_tabs(tool, cx).into_any_element(),
        }
    }

    fn island(&self, tool: Tool, cx: &mut Context<Self>) -> Div {
        let theme = Theme::of(cx).clone();
        div().rounded(px(10.)).overflow_hidden().bg(theme.island).text_color(theme.text).child(self.tool_view(tool, cx))
    }

    fn divider(&self, dock: Dock) -> Stateful<Div> {
        let base = div().id(match dock {
            Dock::Left => "divide-left",
            Dock::Right => "divide-right",
            Dock::Bottom => "divide-bottom",
        });
        let base = if dock == Dock::Bottom { base.h(px(6.)).w_full().cursor(CursorStyle::ResizeUpDown) } else { base.w(px(6.)).h_full().cursor(CursorStyle::ResizeLeftRight) };
        base.flex_none().on_drag(Divider(dock), |_, _, _, cx| cx.new(|_| NoDrag))
    }

    fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = Theme::of(cx).clone();
        let project = self.project.read(cx);
        let mut crumbs: Vec<String> = Vec::new();
        let mut right: Vec<String> = Vec::new();
        let mut counts = (0, 0, 0);
        if let Some(editor) = self.active_editor() {
            let editor = editor.read(cx);
            let buffer = editor.buffer.read(cx);
            let at = editor.position(cx);
            if let Some(path) = &buffer.path {
                let parts: Vec<String> = project.relative(path).split('/').filter(|p| !p.is_empty()).map(str::to_string).collect();
                let skip = if project.root.is_some() { 0 } else { parts.len().saturating_sub(4) };
                crumbs.extend(parts.into_iter().skip(skip));
            }
            crumbs.extend(buffer.enclosing_symbols(at.line).iter().map(|s| s.name.clone()));
            let selected = editor.selected_text(cx).chars().count();
            right.push(if editor.selections.len() > 1 {
                format!("{} carets", editor.selections.len())
            } else if selected > 0 {
                format!("{}:{} ({selected} selected)", at.line + 1, at.column + 1)
            } else {
                format!("{}:{}", at.line + 1, at.column + 1)
            });
            if let Some(m) = &buffer.manifest {
                right.push(if m.hard_tabs { "Tab".into() } else { format!("{} spaces", m.indent) });
                right.push(m.name.clone());
            }
            counts = buffer.problem_counts();
        }
        let last = crumbs.len().saturating_sub(1);
        let trail = crumbs.into_iter().enumerate().map(|(i, c)| {
            div().flex().flex_none().items_center().gap(px(3.)).when(i > 0, |d| d.child(small_icon("right", theme.faint).size(px(9.)))).child(div().text_color(if i == last { theme.text } else { theme.muted }).child(c))
        });
        let working = project.engines.iter().find_map(|(name, status, _)| match status {
            Status::Working(what) => Some(format!("{name}: {what}")),
            Status::Starting => Some(format!("Starting {name}")),
            _ => None,
        });
        let indexing = project.indexing.as_ref().map(|a| {
            let count = |n: usize| usage::thousands(n);
            match a.paused {
                true if a.total == 0 => "Indexing is paused".to_string(),
                true => format!("Indexing paused at {} of {}", count(a.done), count(a.total)),
                false => format!("Indexing {} of {}. {}", count(a.done), count(a.total), a.why),
            }
        });
        let activity = working.filter(|_| indexing.is_none());
        let missing = project.server_status.iter().find_map(|(name, s)| matches!(s, Status::Missing { .. }).then(|| name.clone()));
        let own = usage::format(project.memory);
        let engines: Vec<String> = project.engines.iter().filter(|e| e.2 > 0).map(|(name, _, bytes)| format!("{name} {}", usage::format(*bytes))).collect();
        div()
            .h(px(28.))
            .flex_none()
            .px(px(14.))
            .flex()
            .items_center()
            .gap(px(14.))
            .text_size(px(12.))
            .text_color(theme.muted)
            .child(div().flex_1().min_w(px(0.)).flex().items_center().gap(px(3.)).overflow_hidden().children(trail))
            .children(activity.map(|a| div().flex_none().child(a)))
            .children(indexing.map(|text| {
                div().id("indexing").flex_none().max_w(px(460.)).truncate().cursor_pointer().child(text).on_click(cx.listener(|this, event: &ClickEvent, window, cx| this.index_menu(event.position(), window, cx)))
            }))
            .children(self.active_editor().and_then(|e| crate::vim::status(e.read(cx), e.entity_id(), cx)).map(|s| div().flex_none().font_family(CODE_FONT).text_color(theme.text).child(s)))
            .children(self.plugins.read(cx).status().into_iter().map(|s| div().flex_none().child(s)).collect::<Vec<_>>())
            .children(missing.map(|name| {
                div().id("missing").flex_none().cursor_pointer().text_color(theme.warning).child(format!("{name} is not installed")).on_click(cx.listener(|this, _, window, cx| this.install_server(window, cx)))
            }))
            .children(self.assisting.clone().map(|text| {
                div().id("assisting").flex().flex_none().items_center().gap(px(5.)).cursor_pointer().text_color(theme.accent).tooltip(|_, cx| tooltip("Click to stop".into(), cx)).child(small_icon("agent", theme.accent).size(px(12.))).child(text).on_click(cx.listener(|this, _, _, cx| this.stop_assisting(cx)))
            }))
            .children(self.update_note(cx))
            .when(counts.0 + counts.1 + counts.2 > 0, |d| {
                d.child(
                    div()
                        .id("counts")
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(4.))
                        .cursor_pointer()
                        .when(counts.0 > 0, |d| d.child(small_icon("problems", theme.error).size(px(12.))).child(counts.0.to_string()))
                        .when(counts.1 > 0, |d| d.child(small_icon("warning", theme.warning).size(px(12.))).child(counts.1.to_string()))
                        .when(counts.2 > 0, |d| d.child(small_icon("bulb", theme.accent).size(px(12.))).child(counts.2.to_string()))
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_tool(Tool::Problems, window, cx))),
                )
            })
            .children(right.into_iter().map(|r| div().flex_none().child(r)))
            .child(
                div()
                    .id("memory")
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(5.))
                    .cursor_pointer()
                    .tooltip(|_, cx| tooltip("Memory in use. Click for each process.".into(), cx))
                    .child(small_icon("gauge", theme.muted).size(px(13.)))
                    .child(std::iter::once(own).chain(engines).collect::<Vec<_>>().join("  +  "))
                    .on_click(cx.listener(|this, event: &ClickEvent, window, cx| this.engine_menu(event.position(), window, cx))),
            )
    }

    /// What the index did lately and why, and ways to stop it or start over.
    pub fn index_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.project.read(cx).index.clone() else { return };
        let mut items = vec![
            MenuItem::new(if index.is_paused() { "Continue indexing" } else { "Pause indexing" }, |w, _, cx| w.project.update(cx, |p, cx| p.pause_indexing(cx))),
            MenuItem::new("Start the index over…", |w, window, cx| {
                w.confirm("Start the index over?", "Every file is read again. Nothing in the project changes. This is only worth it when search misses something it should find.", "Start over", window, cx, |w, _, cx| w.project.update(cx, |p, cx| p.rebuild_index(cx)))
            }),
        ];
        let runs = index.history();
        if !runs.is_empty() {
            items.push(MenuItem::separator());
        }
        for run in runs.into_iter().take(8) {
            let since = |at: u64| match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()).saturating_sub(at) / 60 {
                0 => "just now".to_string(),
                minutes @ 1..=59 => format!("{minutes} min ago"),
                minutes @ 60..=1439 => format!("{} h ago", minutes / 60),
                _ => phoenix_core::git::ago(at),
            };
            let files = format!("{} file{}", usage::thousands(run.files), if run.files == 1 { "" } else { "s" });
            items.push(MenuItem::new(format!("{}  ·  {files} in {:.1} s, {}", run.why, run.took.as_secs_f32(), since(run.at)), |_, _, _| {}));
        }
        self.show_menu(at, items, window, cx);
    }

    pub fn engine_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let project = self.project.read(cx);
        let mut items = vec![MenuItem::new(format!("Phoenix  {}", usage::format(project.memory)), |_, _, _| {})];
        if let Some(index) = &project.index {
            let stats = index.stats();
            items.push(MenuItem::new(format!("Index on disk  {}, {} files, {} symbols", usage::format(stats.disk_bytes as u64), usage::thousands(stats.files), usage::thousands(stats.symbols)), move |w, window, cx| w.index_menu(at, window, cx)));
            items.push(MenuItem::separator());
        }
        let plugin_names: Vec<(String, String)> = self.plugins.read(cx).list.iter().map(|p| (p.1.name.clone(), p.1.id.clone())).collect();
        for (name, _, bytes) in project.engines.iter().filter(|e| e.2 > 0 && e.0 != "Agent" && e.0 != "Debugger") {
            let server = name.clone();
            if let Some((_, id)) = plugin_names.iter().find(|p| p.0 == *name).cloned() {
                items.push(MenuItem::new(format!("Stop {name}  {}", usage::format(*bytes)), move |w, _, cx| w.plugins.update(cx, |p, cx| p.stop(&id, cx))));
                continue;
            }
            items.push(MenuItem::new(format!("Stop {name}  {}", usage::format(*bytes)), move |w, _, cx| w.project.read(cx).servers.stop(&server)));
        }
        items.push(MenuItem::new("Performance settings…", |w, window, cx| w.open_settings(Page::Intelligence, window, cx)));
        self.show_menu(at, items, window, cx);
    }

    fn install_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let project = self.project.read(cx);
        let missing = project.server_status.values().find_map(|s| match s {
            Status::Missing { command, .. } => Some(command.clone()),
            _ => None,
        });
        let program = missing.and_then(|command| project.packs.installed().iter().filter_map(|m| m.server.clone()).find(|t| t.command == command));
        if let Some(program) = program {
            self.install_tool(program, None, window, cx);
        }
    }

    fn render_overlay(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = Theme::of(cx).clone();
        let (overlay, _) = self.overlay.as_ref()?;
        let shade = div().id("shade").absolute().inset_0().occlude().on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.dismiss(window, cx)));
        if let Overlay::Menu(at, items) = overlay {
            let rows = items.iter().enumerate().map(|(i, item)| match item.act.clone() {
                None => div().h(px(1.)).my(px(4.)).bg(theme.border).into_any_element(),
                Some(act) => div()
                    .id(("menu", i))
                    .h(px(27.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .text_size(px(13.))
                    .hover(|s| s.bg(theme.selected))
                    .child(item.label.clone())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.dismiss(window, cx);
                        act(this, window, cx);
                    }))
                    .into_any_element(),
            });
            let menu = popup(cx).min_w(px(190.)).py(px(5.)).overflow_hidden().children(rows);
            let menu = anchored().position(*at).snap_to_window_with_margin(px(8.)).child(menu);
            return Some(shade.on_mouse_down(MouseButton::Right, cx.listener(|this, _, window, cx| this.dismiss(window, cx))).child(menu).into_any_element());
        }
        let (content, top) = match overlay {
            Overlay::Picker(picker) => (picker.clone().into_any_element(), 0.13),
            Overlay::Find(dialog) => (dialog.clone().into_any_element(), 0.09),
            Overlay::Breakpoint(view) => (view.clone().into_any_element(), 0.2),
            Overlay::Connect(view) => (view.clone().into_any_element(), 0.12),
            Overlay::Settings(view) => (view.clone().into_any_element(), 0.1),
            Overlay::Projects(view) => (view.clone().into_any_element(), 0.12),
            Overlay::Prompt(prompt) => (self.render_prompt(prompt, cx).into_any_element(), 0.24),
            Overlay::Menu(..) => return None,
        };
        // Clicks inside must not reach the shade.
        let content = div().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).child(content);
        Some(shade.flex().flex_col().items_center().pt(window.viewport_size().height * top).child(content).into_any_element())
    }

    fn render_prompt(&self, prompt: &Prompt, cx: &mut Context<Self>) -> Div {
        let theme = Theme::of(cx).clone();
        popup(cx)
            .w(px(430.))
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .key_context("Prompt")
            .when(prompt.input.is_none(), |d| {
                d.track_focus(&prompt.focus).on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "enter" {
                        this.accept_prompt(window, cx);
                        cx.stop_propagation();
                    }
                }))
            })
            .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(prompt.title.clone()))
            .when(!prompt.text.is_empty(), |d| {
                // "This runs:" and a blank line come before a command, which should look like one.
                let (text, command) = prompt.text.split_once(":\n\n").map_or((prompt.text.to_string(), None), |(t, c)| (format!("{t}:"), Some(c.to_string())));
                d.child(div().text_size(px(13.)).line_height(px(20.)).text_color(theme.muted).child(text)).children(command.map(|c| {
                    div().p(px(10.)).rounded(px(7.)).border_1().border_color(theme.border).bg(theme.editor).font_family(CODE_FONT).text_size(px(12.)).line_height(px(18.)).child(c)
                }))
            })
            .children(prompt.input.as_ref().map(|i| div().h(px(32.)).px(px(10.)).flex().items_center().rounded(px(7.)).border_1().border_color(theme.accent).bg(theme.editor).child(i.clone())))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(button("cancel", "Cancel", false, cx).on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx))))
                    .child(button("accept", prompt.button.clone(), true, cx).on_click(cx.listener(|this, _, window, cx| this.accept_prompt(window, cx)))),
            )
    }

    fn save_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt("Save this arrangement of windows as", "", "Save", window, cx, |w, name, _, cx| {
            let (name, tools) = (name.trim().to_string(), w.tools.clone());
            if !name.is_empty() {
                w.show_toast(format!("Saved. Switch Layout brings {name} back in any project."), false, cx);
                crate::settings::Settings::change(cx, |s| { s.layouts.insert(name, tools); });
            }
        });
    }

    fn switch_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut layouts: Vec<(String, Tools)> = crate::settings::Settings::of(cx).layouts.clone().into_iter().collect();
        let mut first = Tools::default();
        first.show(Tool::Project);
        layouts.insert(0, ("Default".into(), first));
        let items = layouts.into_iter().map(|(name, tools)| {
            navigate::item(navigate::glyph("split"), name, "", Self::later(cx, move |w, _, cx| {
                w.tools = tools.clone();
                w.save_session(cx);
                cx.notify();
            }))
        });
        let items = items.collect();
        self.pick("Switch layout", "Filter", vec![], 0, "", 420., crate::picker::fixed(items), window, cx);
    }

    fn drag(&mut self, event: &DragMoveEvent<Divider>, _: &mut Window, cx: &mut Context<Self>) {
        let (at, bounds) = (event.event.position, event.bounds);
        let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        match event.drag(cx).0 {
            Dock::Left => self.tools.left = (f32::from(at.x - bounds.left()) - 43.).clamp(160., w * 0.6),
            Dock::Right => self.tools.right = (f32::from(bounds.right() - at.x) - 43.).clamp(160., w * 0.6),
            Dock::Bottom => self.tools.bottom = (f32::from(bounds.bottom() - at.y) - 31.).clamp(110., h * 0.8),
        }
        cx.notify();
    }

    fn wire(&self, root: Div, cx: &mut Context<Self>) -> Div {
        macro_rules! on {
            ($root:expr, $($action:ty => |$this:ident, $window:ident, $cx:ident| $body:expr;)*) => {
                $root$(.on_action(cx.listener(|$this: &mut Self, _: &$action, $window, $cx| { let _ = &$window; $body; })))*
            };
        }
        on!(root,
            SearchEverywhere => |t, w, cx| t.search_everywhere(0, w, cx);
            GoToType => |t, w, cx| t.search_everywhere(1, w, cx);
            GoToFile => |t, w, cx| t.search_everywhere(2, w, cx);
            GoToSymbol => |t, w, cx| t.search_everywhere(3, w, cx);
            FindAction => |t, w, cx| t.search_everywhere(4, w, cx);
            RecentFiles => |t, w, cx| t.recent_files(w, cx);
            FileStructure => |t, w, cx| t.file_structure(w, cx);
            FindInFiles => |t, w, cx| t.find_in_files(None, w, cx);
            GoToDeclaration => |t, w, cx| t.locate("textDocument/definition", w, cx);
            GoToImplementation => |t, w, cx| t.locate("textDocument/implementation", w, cx);
            GoToTypeDeclaration => |t, w, cx| t.locate("textDocument/typeDefinition", w, cx);
            FindUsages => |t, w, cx| t.locate("textDocument/references", w, cx);
            Rename => |t, w, cx| t.rename_symbol(w, cx);
            ShowActions => |t, w, cx| t.show_actions(w, cx);
            ReformatCode => |t, _w, cx| t.reformat(cx);
            OptimizeImports => |t, _w, cx| t.optimize_imports(cx);
            GoToLine => |t, w, cx| t.go_to_line(w, cx);
            GoBack => |t, w, cx| t.history(true, w, cx);
            GoForward => |t, w, cx| t.history(false, w, cx);
            FindInFile => |t, w, cx| t.find_in_editor(false, w, cx);
            ReplaceInFile => |t, w, cx| t.find_in_editor(true, w, cx);
            FindNext => |t, _w, cx| if let Some(f) = t.panes[t.pane].find.clone() { f.update(cx, |f, cx| f.step(true, cx)) };
            FindPrevious => |t, _w, cx| if let Some(f) = t.panes[t.pane].find.clone() { f.update(cx, |f, cx| f.step(false, cx)) };
            Save => |t, _w, cx| t.save_everything(cx);
            SaveAll => |t, _w, cx| t.save_everything(cx);
            CloseTab => |t, w, cx| if t.panes[t.pane].tabs.is_empty() { t.with_shell(w, cx, |s, w, cx| s.close(s.active, w, cx)) } else { let (p, a) = (t.pane, t.panes[t.pane].active); t.close_tab(p, a, w, cx) };
            ReopenTab => |t, w, cx| if let Some(path) = t.closed.pop() { t.open_path(&path, None, false, w, cx) };
            NextEditorTab => |t, w, cx| { let p = &t.panes[t.pane]; if !p.tabs.is_empty() { let at = (p.active + 1) % p.tabs.len(); t.select_tab(t.pane, at, w, cx) } };
            PreviousEditorTab => |t, w, cx| { let p = &t.panes[t.pane]; if !p.tabs.is_empty() { let at = (p.active + p.tabs.len() - 1) % p.tabs.len(); t.select_tab(t.pane, at, w, cx) } };
            RunSelected => |t, w, cx| t.run_selected(false, w, cx);
            DebugSelected => |t, w, cx| t.run_selected(true, w, cx);
            RunHere => |t, w, cx| t.run_here(false, w, cx);
            DebugHere => |t, w, cx| t.run_here(true, w, cx);
            ChooseRun => |t, w, cx| t.choose_run(w, cx);
            StopRun => |t, _w, cx| t.stop_run(cx);
            ProfileSelected => |t, w, cx| t.profile_selected(w, cx);
            OpenProfile => |t, w, cx| t.open_profile(w, cx);
            RunCoverage => |t, w, cx| t.run_coverage(w, cx);
            ClearMarks => |t, _w, cx| t.clear_marks(cx);
            AttachToProcess => |t, w, cx| t.attach_to_process(w, cx);
            RunToCursor => |t, _w, cx| t.run_to_cursor(cx);
            MuteBreakpoints => |t, _w, cx| t.project.update(cx, |p, cx| p.toggle_muted(cx));
            EvaluateExpression => |t, w, cx| t.evaluate_expression(w, cx);
            EditBreakpoint => |t, w, cx| if let (Some(e), Some(path)) = (t.active_editor(), t.active_path(cx)) { let line = e.read(cx).position(cx).line; let b = t.project.read(cx).breakpoints_in(&path).get(&line).cloned().unwrap_or_default(); t.edit_breakpoint(path, line, b, w, cx) };
            Resume => |t, _w, cx| t.project.update(cx, |p, cx| p.debug_step("continue", cx));
            StepOver => |t, _w, cx| t.project.update(cx, |p, cx| p.debug_step("next", cx));
            StepInto => |t, _w, cx| t.project.update(cx, |p, cx| p.debug_step("stepIn", cx));
            StepOut => |t, _w, cx| t.project.update(cx, |p, cx| p.debug_step("stepOut", cx));
            ToggleBreakpoint => |t, _w, cx| if let (Some(e), Some(path)) = (t.active_editor(), t.active_path(cx)) { let line = e.read(cx).position(cx).line; t.project.update(cx, |p, cx| p.toggle_breakpoint(&path, line, cx)); e.update(cx, |_, cx| cx.notify()) };
            CommitChanges => |t, w, cx| { t.show_tool(Tool::Commit, cx); let f = t.commit.read(cx).message.read(cx).focus.clone(); w.focus(&f, cx) };
            Push => |t, _w, cx| t.push(cx);
            Pull => |t, w, cx| t.pull(w, cx);
            Fetch => |t, _w, cx| t.fetch(cx);
            MergeBranch => |t, w, cx| t.merge_branch(w, cx);
            RebaseBranch => |t, w, cx| t.rebase_branch(w, cx);
            Stash => |t, w, cx| t.stash(w, cx);
            Unstash => |t, w, cx| t.unstash(w, cx);
            ResolveConflicts => |t, w, cx| if !t.next_conflict(w, cx) { t.show_toast("There are no conflicts to resolve".into(), false, cx) };
            CompareWithBranch => |t, w, cx| t.compare_with_branch(w, cx);
            CompareWithRevision => |t, w, cx| t.compare_with_revision(w, cx);
            CompareWithClipboard => |t, w, cx| t.compare_with_clipboard(w, cx);
            CompareWithFile => |t, w, cx| t.compare_with_file(w, cx);
            Branches => |t, w, cx| t.branches(w, cx);
            ShowDiff => |t, w, cx| t.show_diff(w, cx);
            Annotate => |t, _w, cx| t.annotate(cx);
            FileHistory => |t, _w, cx| t.file_history(cx);
            ProjectTool => |t, w, cx| t.toggle_tool(Tool::Project, w, cx);
            CommitTool => |t, w, cx| t.toggle_tool(Tool::Commit, w, cx);
            StructureTool => |t, w, cx| t.toggle_tool(Tool::Structure, w, cx);
            FindTool => |t, w, cx| t.toggle_tool(Tool::Find, w, cx);
            RunTool => |t, w, cx| t.toggle_tool(Tool::Run, w, cx);
            DebugTool => |t, w, cx| t.toggle_tool(Tool::Debug, w, cx);
            ProblemsTool => |t, w, cx| t.toggle_tool(Tool::Problems, w, cx);
            GitTool => |t, w, cx| t.toggle_tool(Tool::Git, w, cx);
            TerminalTool => |t, w, cx| t.toggle_tool(Tool::Terminal, w, cx);
            DatabaseTool => |t, w, cx| t.toggle_tool(Tool::Database, w, cx);
            PluginsPage => |t, w, cx| t.open_settings(Page::Plugins, w, cx);
            crate::database::RunStatement => |t, w, cx| if !t.run_mark(cx) { t.run_sql_file(w, cx) };
            AgentTool => |t, w, cx| t.toggle_tool(Tool::Agent, w, cx);
            NewTerminal => |t, w, cx| t.new_terminal(None, w, cx);
            HideTools => |t, _w, cx| { t.tools.hide_all(); t.save_session(cx); cx.notify() };
            SplitDown => |t, w, cx| t.split(true, w, cx);
            Unsplit => |t, w, cx| t.unsplit(w, cx);
            NextSplit => |t, w, cx| t.next_pane(w, cx);
            NewProjectWindow => |t, w, cx| t.new_window(false, w, cx);
            MoveToNewWindow => |t, w, cx| t.new_window(true, w, cx);
            SaveLayout => |t, w, cx| t.save_layout(w, cx);
            SwitchLayout => |t, w, cx| t.switch_layout(w, cx);
            SplitRight => |t, w, cx| t.split(false, w, cx);
            SelectInProject => |t, _w, cx| if let Some(path) = t.active_path(cx) { t.show_tool(Tool::Project, cx); t.tree.update(cx, |tree, cx| tree.reveal(&path, cx)) };
            ToggleTheme => |t, w, cx| t.toggle_theme(w, cx);
            BiggerText => |t, _w, cx| t.resize_text(1., cx);
            SmallerText => |t, _w, cx| t.resize_text(-1., cx);
            AskAgent => |t, w, cx| t.ask_agent(None, w, cx);
            About => |t, w, cx| t.confirm(concat!("Phoenix ", env!("CARGO_PKG_VERSION")), "A fast native window into your projects. Open source under the Apache License 2.0.", "OK", w, cx, |_, _, _| {});
            Preferences => |t, w, cx| t.open_settings(Page::Appearance, w, cx);
            TogglePreview => |t, _w, cx| {
                let now = t.active_editor().and_then(|e| t.previews.get(&e.entity_id()).map(|p| p.read(cx).shown)).unwrap_or(Shown::Source);
                t.show_as(match now { Shown::Source => Shown::Both, Shown::Both => Shown::Preview, Shown::Preview => Shown::Source }, cx)
            };
            Themes => |t, w, cx| t.open_settings(Page::Themes, w, cx);
            LanguagePacks => |t, w, cx| t.open_settings(Page::Languages, w, cx);
            WriteCommitMessage => |t, _w, cx| t.write_commit_message(cx);
            EditWithAgent => |t, w, cx| t.edit_with_agent(w, cx);
            ExplainWithAgent => |t, _w, cx| t.explain_with_agent(cx);
            ReviewWithAgent => |t, w, cx| t.review_with_agent(w, cx);
            FixRunWithAgent => |t, w, cx| t.fix_run_with_agent(w, cx);
            LocalHistory => |t, w, cx| t.local_history(w, cx);
            ToggleBookmark => |t, _w, cx| t.toggle_bookmark(cx);
            Bookmarks => |t, w, cx| t.show_bookmarks(w, cx);
            RecentLocations => |t, w, cx| t.recent_locations(w, cx);
            PasteFromHistory => |t, w, cx| t.paste_from_history(w, cx);
            Scratch => |t, w, cx| t.scratch(w, cx);
            Todos => |t, _w, cx| t.show_todos(cx);
            PeekDefinition => |t, _w, cx| t.peek_definition(cx);
            ManageProjects => |t, w, cx| t.show_projects(w, cx);
            NextProject => |t, w, cx| t.next_project(true, w, cx);
            PreviousProject => |t, w, cx| t.next_project(false, w, cx);
            CloseProject => |t, w, cx| t.with_shell(w, cx, |s, w, cx| s.close(s.active, w, cx));
            Worktrees => |t, w, cx| t.worktrees(w, cx);
            CheckAllFiles => |t, _w, cx| { t.show_tool(Tool::Problems, cx); t.project.update(cx, |p, cx| p.check_everything(cx).detach()) };
            CheckUpdates => |t, w, cx| t.check_updates(w, cx);
            IndexActivity => |t, w, cx| { let s = w.viewport_size(); t.index_menu(point(s.width - px(460.), s.height - px(30.)), w, cx) };
            PauseIndexing => |t, _w, cx| t.project.update(cx, |p, cx| p.pause_indexing(cx));
            Engines => |t, w, cx| { let s = w.viewport_size(); t.engine_menu(point(s.width - px(300.), s.height - px(30.)), w, cx) };
            OpenFile => |_t, w, cx| {
                let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: None });
                cx.spawn_in(w, async move |this, cx| if let Ok(Ok(Some(paths))) = paths.await {
                    let _ = this.update_in(cx, |this, w, cx| for path in paths { this.open_path(&path, None, false, w, cx) });
                }).detach()
            };
        )
        .on_action(cx.listener(|this, command: &crate::plugins::PluginCommand, _, cx| this.plugin_command(&command.name, cx)))
        .on_action(cx.listener(|this, _: &editor::Escape, window, cx| {
            if this.overlay.is_some() {
                return this.dismiss(window, cx);
            }
            // Escape from any tool window returns to the code.
            if let Some(tab) = this.active_tab() {
                let focus = tab.focus(cx);
                window.focus(&focus, cx);
            }
        }))
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((at, items)) = self.waiting_menu.take() {
            self.show_menu(at, items, window, cx);
        }
        let theme = Theme::of(cx).clone();
        let quiet = self.project.read(cx).root.is_none();
        let stripe = || div().w(px(40.)).flex_none().h_full().flex().flex_col().items_center().gap(px(4.));
        let line = |theme: &Theme| div().w(px(18.)).h(px(1.)).my(px(2.)).bg(theme.border);
        let every = self.all_tools(cx);
        let used = |place: Place| every.iter().any(|s| self.tools.place(s.0) == place);
        let grid = self.render_grid(&self.grid.clone(), Vec::new(), cx);
        let bottom = self.dock(Dock::Bottom, cx).map(|d| div().h(px(self.tools.bottom)).w_full().flex_none().child(d));
        let (inner, outer) = if self.tools.wide { (None, bottom) } else { (bottom, None) };
        let center = div()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h(px(0.)).child(grid))
            .when_some(inner, |d, bottom| d.child(self.divider(Dock::Bottom)).child(bottom));
        let left = self.dock(Dock::Left, cx).filter(|_| !quiet).map(|d| div().w(px(self.tools.left)).h_full().flex_none().child(d));
        let right = self.dock(Dock::Right, cx).map(|d| div().w(px(self.tools.right)).h_full().flex_none().child(d));
        let row = div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .when_some(left, |d, left| d.child(left).child(self.divider(Dock::Left)))
            .child(center)
            .when_some(right, |d, right| d.child(self.divider(Dock::Right)).child(right));
        let middle = div()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .flex_col()
            .child(row)
            .when_some(outer, |d, bottom| d.child(self.divider(Dock::Bottom)).child(bottom));
        let body = div().flex_1().min_h(px(0.)).flex();
        let body = if quiet {
            body.child(div().w(px(6.))).child(middle).child(div().w(px(6.)))
        } else {
            let left = stripe()
                .child(self.tool_group(Place::LeftTop, cx))
                .when(used(Place::LeftTop) && used(Place::LeftBottom), |d| d.child(line(&theme)))
                .child(self.tool_group(Place::LeftBottom, cx))
                .child(div().flex_1())
                .child(self.tool_group(Place::BottomLeft, cx));
            let right = stripe()
                .child(self.tool_group(Place::RightTop, cx))
                .when(used(Place::RightTop) && used(Place::RightBottom), |d| d.child(line(&theme)))
                .child(self.tool_group(Place::RightBottom, cx))
                .child(div().flex_1())
                .child(self.tool_group(Place::BottomRight, cx));
            body.child(left).child(middle).child(right)
        };
        let toast = self.toast.clone().map(|(text, error)| {
            popup(cx)
                .absolute()
                .right(px(52.))
                .bottom(px(40.))
                .max_w(px(440.))
                .px(px(14.))
                .py(px(10.))
                .flex()
                .items_start()
                .gap(px(9.))
                .text_size(px(13.))
                .child(icon(if error { "problems" } else { "check" }, if error { theme.error } else { theme.added }))
                .child(div().min_w(px(0.)).child(text))
        });
        let root = div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .key_context("Workspace")
            .track_focus(&self.focus)
            .bg(theme.frame)
            .text_color(theme.text)
            .font(Font { features: FontFeatures::disable_ligatures(), ..font(crate::assets::UI_FONT) })
            .text_size(px(13.))
            .line_height(px(18.))
            .on_drag_move(cx.listener(Self::drag))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                for path in paths.paths() {
                    if path.is_dir() { let path = path.clone(); cx.defer(move |cx| crate::shell::go_to(path, false, Vec::new(), cx)) } else { this.open_path(path, None, false, window, cx) }
                }
            }));
        let title = self.title_bar(window, cx).into_any_element();
        let status = self.status_bar(cx).into_any_element();
        let overlay = self.render_overlay(window, cx);
        self.wire(root, cx).child(title).child(body).child(status).children(toast).children(overlay)
    }
}
