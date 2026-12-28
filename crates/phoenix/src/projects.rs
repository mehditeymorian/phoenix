//! The project manager: every project opened before, and ways to open, clone or start one.
use crate::editor::{self, Editor, EditorEvent};
use crate::settings::{self, Known};
use crate::theme::Theme;
use crate::ui::*;
use crate::workspace::Workspace;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use std::path::{Path, PathBuf};

pub enum ProjectsEvent {
    Close,
    /// Open it, in a window of its own or in place of this one.
    Open(PathBuf, bool),
    Browse,
    Clone,
    New,
}
impl EventEmitter<ProjectsEvent> for ProjectsView {}

struct Row {
    known: Known,
    branch: Option<String>,
    open: bool,
    here: bool,
}

pub struct ProjectsView {
    current: Option<PathBuf>,
    query: Entity<Editor>,
    rows: Vec<Row>,
    selected: usize,
    scroll: ScrollHandle,
    pub focus: FocusHandle,
    _subscription: Subscription,
}

/// The branch a project is on, read straight from the file, so a long list costs nothing.
fn branch(root: &Path) -> Option<String> {
    let mut git = root.join(".git");
    if git.is_file() {
        let link = std::fs::read_to_string(&git).ok()?;
        git = root.join(link.trim().strip_prefix("gitdir: ")?);
    }
    let head = std::fs::read_to_string(git.join("HEAD")).ok()?;
    Some(head.trim().strip_prefix("ref: refs/heads/").map_or_else(|| head.chars().take(8).collect(), str::to_string))
}

/// `~/code/x` instead of the whole path.
pub fn short_path(path: &Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    match path.strip_prefix(&home) {
        Ok(rest) if !home.as_os_str().is_empty() => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

impl ProjectsView {
    pub fn new(current: Option<PathBuf>, open: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = Editor::field("Find a project", window, cx);
        let subscription = cx.subscribe_in(&query, window, |this, _, event, _, cx| match event {
            EditorEvent::Changed => {
                this.selected = 0;
                cx.notify();
            }
            EditorEvent::Confirm => this.choose(false, cx),
            EditorEvent::Cancelled => cx.emit(ProjectsEvent::Close),
            _ => {}
        });
        let focus = query.read(cx).focus.clone();
        let mut this = Self { current, query, rows: Vec::new(), selected: 0, scroll: ScrollHandle::new(), focus, _subscription: subscription };
        this.load(&open);
        this
    }

    fn load(&mut self, open: &[PathBuf]) {
        self.rows = settings::known_projects()
            .into_iter()
            .map(|known| Row { branch: branch(&known.path), open: open.contains(&known.path), here: self.current.as_ref() == Some(&known.path), known })
            .collect();
    }

    fn shown(&self, cx: &App) -> Vec<usize> {
        let query = self.query.read(cx).text(cx);
        let query = query.trim();
        let mut hits: Vec<(i32, usize)> = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| {
                if query.is_empty() {
                    // The one on screen is not somewhere to go.
                    return (!r.here).then_some((0, i));
                }
                let name = r.known.path.file_name().unwrap_or_default().to_string_lossy();
                let by_name = phoenix_core::fuzzy::matches(query, &name).map(|m| m.0 + 100);
                Some((by_name.or_else(|| phoenix_core::fuzzy::matches(query, &r.known.path.to_string_lossy()).map(|m| m.0))?, i))
            })
            .collect();
        hits.sort_by_key(|h| std::cmp::Reverse(h.0));
        hits.into_iter().map(|h| h.1).collect()
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let count = self.shown(cx).len();
        if count > 0 {
            self.selected = (self.selected as isize + by).rem_euclid(count as isize) as usize;
            self.scroll.scroll_to_item(self.selected);
            cx.notify();
        }
    }

    fn choose(&mut self, own_window: bool, cx: &mut Context<Self>) {
        if let Some(row) = self.shown(cx).get(self.selected).map(|i| &self.rows[*i]).filter(|r| r.known.path.is_dir()) {
            cx.emit(ProjectsEvent::Open(row.known.path.clone(), own_window));
        }
    }

    fn change(&mut self, path: &Path, change: impl Fn(&mut Vec<Known>), cx: &mut Context<Self>) {
        settings::change_projects(change);
        let open: Vec<PathBuf> = self.rows.iter().filter(|r| r.open && r.known.path != path).map(|r| r.known.path.clone()).collect();
        self.load(&open);
        cx.notify();
    }
}

impl Render for ProjectsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let shown = self.shown(cx);
        let rows = shown.iter().enumerate().map(|(at, i)| {
            let row = &self.rows[*i];
            let path = row.known.path.clone();
            let gone = !path.is_dir();
            let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
            let initial: String = name.chars().filter(|c| c.is_alphanumeric()).take(1).collect::<String>().to_uppercase();
            let note = if gone { "The folder is gone".to_string() } else { short_path(&path) };
            let tag = if row.here { Some("this window") } else if row.open { Some("open") } else { None };
            let (own, pin, drop, open) = (path.clone(), path.clone(), path.clone(), path.clone());
            let pinned = row.known.pinned;
            let group = SharedString::from(format!("project-{at}"));
            div()
                .id(("project-row", at))
                .group(group.clone())
                .h(px(46.))
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(11.))
                .rounded(px(8.))
                .cursor_pointer()
                .when(at == self.selected, |d| d.bg(theme.selected))
                .when(at != self.selected, |d| d.hover(|s| s.bg(theme.hover)))
                .when(gone, |d| d.opacity(0.55))
                .child(div().size(px(26.)).flex_none().flex().items_center().justify_center().rounded(px(6.)).bg(theme.accent.opacity(if gone { 0.3 } else { 0.9 })).text_color(theme.on_accent).text_size(px(13.)).font_weight(FontWeight::BOLD).child(initial))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .text_size(px(13.))
                                .child(div().truncate().child(name))
                                .children(row.branch.clone().map(|b| div().flex().flex_none().items_center().gap(px(3.)).max_w(px(200.)).text_size(px(12.)).text_color(theme.muted).child(small_icon("branch", theme.muted).size(px(11.))).child(div().truncate().child(b))))
                                .children(tag.map(|t| div().flex_none().text_size(px(11.5)).text_color(theme.accent).child(t))),
                        )
                        .child(div().truncate().text_size(px(12.)).text_color(theme.muted).child(note)),
                )
                .when(!gone && !row.open, |d| {
                    d.child(button(("project-new", at), "New window", false, cx).h(px(24.)).text_size(px(12.)).invisible().group_hover(group.clone(), |s| s.visible()).on_click(cx.listener(move |_, _, _, cx| {
                        cx.stop_propagation();
                        cx.emit(ProjectsEvent::Open(own.clone(), true));
                    })))
                })
                .child(icon_button(("project-pin", at), "pin", if pinned { "Let it move down the list again" } else { "Keep at the top" }, cx).size(px(23.)).when(pinned, |d| d.child(div().absolute().child(icon("pin", theme.accent)))).when(!pinned, |d| d.invisible().group_hover(group.clone(), |s| s.visible())).on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    let path = pin.clone();
                    this.change(&pin, move |list| list.iter_mut().filter(|k| k.path == path).for_each(|k| k.pinned = !k.pinned), cx);
                })))
                .child(icon_button(("project-drop", at), "close", "Remove from this list. The files stay.", cx).size(px(23.)).invisible().group_hover(group, |s| s.visible()).on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    let path = drop.clone();
                    this.change(&drop, move |list| list.retain(|k| k.path != path), cx);
                })))
                .on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
                    if open.is_dir() {
                        cx.emit(ProjectsEvent::Open(open.clone(), event.modifiers().secondary(cx)));
                    }
                }))
        });
        let rows: Vec<_> = rows.collect();
        let none = rows.is_empty();
        let viewport = window.viewport_size();
        let own = if cfg!(target_os = "macos") { "⌘ Enter" } else { "Ctrl+Enter" };
        popup(cx)
            .w((viewport.width * 0.7).min(px(680.)))
            .max_h((viewport.height * 0.7).min(px(560.)))
            .flex()
            .flex_col()
            .key_context("Projects")
            .on_action(cx.listener(|this, _: &editor::Up, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &editor::Down, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &OpenInNewWindow, _, cx| this.choose(true, cx)))
            .on_action(cx.listener(|_, _: &editor::Escape, _, cx| cx.emit(ProjectsEvent::Close)))
            .child(
                div()
                    .flex_none()
                    .h(px(48.))
                    .px(px(14.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(small_icon("search", theme.muted))
                    .child(div().flex_1().min_w(px(0.)).child(self.query.clone()))
                    .child(button("projects-open", "Open…", false, cx).on_click(cx.listener(|_, _, _, cx| cx.emit(ProjectsEvent::Browse))))
                    .child(button("projects-clone", "Clone…", false, cx).on_click(cx.listener(|_, _, _, cx| cx.emit(ProjectsEvent::Clone))))
                    .child(button("projects-new", "New…", false, cx).on_click(cx.listener(|_, _, _, cx| cx.emit(ProjectsEvent::New)))),
            )
            .child(div().id("projects").flex_1().min_h(px(0.)).overflow_y_scroll().track_scroll(&self.scroll).p(px(8.)).flex().flex_col().children(rows).when(none, |d| d.child(div().py(px(30.)).text_center().text_size(px(13.)).text_color(theme.muted).child("No other projects yet. Open a folder, or clone one."))))
            .child(div().flex_none().h(px(30.)).px(px(16.)).flex().items_center().gap(px(16.)).border_t_1().border_color(theme.border).text_size(px(12.)).text_color(theme.muted).child("Enter opens it here").child(format!("{own} opens a new window")))
    }
}

actions!(projects, [OpenInNewWindow]);

/// Brings a project to the front if it is open somewhere, else opens it. `replace` closes that window once the
/// new one is there.
pub fn go_to(path: PathBuf, replace: Option<(AnyWindowHandle, WindowBounds)>, cx: &mut App) {
    let there = cx.windows().into_iter().find(|w| w.downcast::<Workspace>().is_some_and(|h| h.read(cx).is_ok_and(|w| w.project.read(cx).root.as_ref() == Some(&path))));
    match there {
        Some(handle) => {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        }
        None => crate::open_in_place(path, replace, cx),
    }
}

/// The folder a clone would make, from its address.
pub fn clone_name(address: &str) -> String {
    address.trim().trim_end_matches('/').trim_end_matches(".git").rsplit(['/', ':']).next().unwrap_or_default().to_string()
}

#[cfg(test)]
mod tests {
    #[test]
    fn clones_are_named_after_their_address() {
        for address in ["https://github.com/a/orders.git", "git@github.com:a/orders", "ssh://host/orders/"] {
            assert_eq!(super::clone_name(address), "orders");
        }
    }
}
