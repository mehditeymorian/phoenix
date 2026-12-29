//! The Git window: history as a graph, one commit's files, and comparisons of two revisions.
use crate::editor::{Editor, EditorEvent};
use crate::panels::{list_row, split_path};
use crate::project::{Project, ProjectEvent};
use crate::theme::Theme;
use crate::ui::*;
use crate::workspace::Workspace;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use phoenix_core::git::{Change, Commit};
use phoenix_core::vcs::{self, GraphRow, LogQuery};
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

const LANE: f32 = 13.;
const ROW: f32 = 25.;
/// Lanes past this are drawn on top of each other rather than pushing the text away.
const MOST_LANES: usize = 9;

struct Compared {
    from: String,
    to: Option<String>,
    left: usize,
}

pub struct LogPanel {
    project: Entity<Project>,
    workspace: WeakEntity<Workspace>,
    commits: Vec<Commit>,
    graph: Rc<Vec<GraphRow>>,
    path: Option<String>,
    /// A list that was found elsewhere, such as the commits of some lines.
    listed: Option<String>,
    all: bool,
    /// Was opened, so it follows the repository. At the start that may be known a moment later.
    wanted: bool,
    filter: Entity<Editor>,
    compared: Option<Compared>,
    selected: Option<usize>,
    /// Files of the selected commit, or of the comparison.
    changes: Vec<Change>,
    loading: Task<()>,
}

impl LogPanel {
    pub fn new(project: Entity<Project>, workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&project, |this: &mut Self, _, event, cx| {
            if matches!(event, ProjectEvent::Git) && this.wanted && this.compared.is_none() && this.listed.is_none() {
                this.reload(Duration::ZERO, cx);
            }
        })
        .detach();
        let filter = Editor::field("Message, author, hash, or code:", window, cx);
        cx.subscribe(&filter, |this: &mut Self, _, event, cx| {
            if matches!(event, EditorEvent::Changed) {
                this.selected = None;
                this.reload(Duration::from_millis(180), cx);
            }
        })
        .detach();
        Self { project, workspace, commits: Vec::new(), graph: Rc::default(), path: None, listed: None, wanted: false, all: true, filter, compared: None, selected: None, changes: Vec::new(), loading: Task::ready(()) }
    }

    pub fn show(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        self.wanted = true;
        self.path = path;
        self.listed = None;
        self.compared = None;
        self.selected = None;
        self.changes.clear();
        self.reload(Duration::ZERO, cx);
    }

    pub fn show_list(&mut self, title: String, commits: Vec<Commit>, cx: &mut Context<Self>) {
        (self.path, self.compared, self.listed) = (None, None, Some(title));
        self.graph = Rc::default();
        self.commits = commits;
        self.changes.clear();
        self.selected = None;
        self.loading = Task::ready(());
        if !self.commits.is_empty() {
            self.select(0, cx);
        }
        cx.notify();
    }

    fn reload(&mut self, wait: Duration, cx: &mut Context<Self>) {
        let Some(repo) = self.project.read(cx).repo.clone() else { return };
        let query = LogQuery { limit: 2000, path: self.path.clone(), all: self.all && self.path.is_none(), text: self.filter.read(cx).text(cx), range: None };
        // A filtered list has gaps, and a graph with gaps lies.
        let draw = query.text.trim().is_empty() && query.path.is_none();
        self.loading = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let work = cx.background_executor().spawn(async move {
                let commits = repo.log(&query).unwrap_or_default();
                let graph = if draw { vcs::graph(&commits) } else { Vec::new() };
                (commits, graph)
            });
            let (commits, graph) = work.await;
            let _ = this.update(cx, |this, cx| {
                let kept = this.selected.and_then(|i| this.commits.get(i)).map(|c| c.hash.clone());
                this.selected = kept.and_then(|hash| commits.iter().position(|c| c.hash == hash));
                this.commits = commits;
                this.graph = Rc::new(graph);
                cx.notify();
            });
        });
    }

    pub fn compare(&mut self, from: String, to: Option<String>, cx: &mut Context<Self>) {
        let Some(repo) = self.project.read(cx).repo.clone() else { return };
        self.compared = Some(Compared { from: from.clone(), to: to.clone(), left: 0 });
        self.path = None;
        self.listed = None;
        self.selected = None;
        self.commits.clear();
        self.graph = Rc::default();
        self.changes.clear();
        self.loading = cx.spawn(async move |this, cx| {
            let found = cx.background_executor().spawn(async move { repo.compare(&from, to.as_deref()) }).await;
            let _ = this.update(cx, |this, cx| {
                match found {
                    Ok(found) => {
                        if let Some(compared) = &mut this.compared {
                            compared.left = found.left.len();
                        }
                        this.commits = found.left.into_iter().chain(found.right).collect();
                        this.changes = found.changes;
                    }
                    Err(error) => {
                        let text = format!("{error:#}");
                        let _ = this.workspace.update(cx, |w, cx| w.show_toast(text, true, cx));
                    }
                }
                cx.notify();
            });
        });
        cx.notify();
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = Some(index);
        cx.notify();
        if self.compared.is_some() {
            return;
        }
        let (Some(repo), Some(commit)) = (self.project.read(cx).repo.clone(), self.commits.get(index).cloned()) else { return };
        self.loading = cx.spawn(async move |this, cx| {
            let changes = cx.background_executor().spawn(async move { repo.commit_changes(&commit.hash) }).await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                this.changes = changes;
                cx.notify();
            });
        });
    }

    /// The lanes beside one commit.
    fn draw_graph(&self, index: usize, theme: &Theme) -> Option<impl IntoElement + use<>> {
        self.graph.get(index)?;
        let graph = self.graph.clone();
        let widest = graph.iter().flat_map(|r| r.lines.iter().map(|l| l.1).chain([r.lane])).max().unwrap_or(0).min(MOST_LANES);
        let inks = [theme.accent, theme.warning, theme.changed, theme.added, theme.error, theme.code(phoenix_core::pack::Style::Constant), theme.code(phoenix_core::pack::Style::Number)];
        let back = theme.panel;
        let drawing = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let row = &graph[index];
                let x = |lane: usize| bounds.left() + px(lane.min(MOST_LANES) as f32 * LANE + LANE * 0.6);
                let (top, middle, bottom) = (bounds.top(), bounds.top() + bounds.size.height * 0.5, bounds.bottom());
                let mut line = |from: Point<Pixels>, to: Point<Pixels>, colour: usize| {
                    let mut path = PathBuilder::stroke(px(1.6));
                    path.move_to(from);
                    if from.x == to.x {
                        path.line_to(to);
                    } else {
                        let half = (from.y + to.y) * 0.5;
                        path.cubic_bezier_to(to, point(from.x, half), point(to.x, half));
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, inks[colour % inks.len()]);
                    }
                };
                for (from, to, colour) in &row.lines {
                    if *from == usize::MAX {
                        line(point(x(row.lane), middle), point(x(*to), bottom), *colour);
                    } else if to == from && *from != row.lane {
                        line(point(x(*from), top), point(x(*to), bottom), *colour);
                    } else {
                        line(point(x(*from), top), point(x(*to), middle), *colour);
                    }
                }
                let colour = row.lines.iter().find(|l| l.1 == row.lane || l.0 == usize::MAX).map_or(0, |l| l.2);
                let dot = Bounds::centered_at(point(x(row.lane), middle), size(px(8.), px(8.)));
                window.paint_quad(quad(dot, px(4.), inks[colour % inks.len()], px(1.5), back, BorderStyle::Solid));
            },
        )
        .size_full();
        Some(div().w(px((widest + 1) as f32 * LANE + 4.)).h(px(ROW)).flex_none().child(drawing))
    }

    fn render_row(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::of(cx).clone();
        let commit = self.commits[i].clone();
        let refs = commit.refs.split(", ").filter(|r| !r.is_empty() && !r.ends_with("/HEAD")).take(4).map(|r| {
            let (tag, name) = r.strip_prefix("tag: ").map_or((false, r), |n| (true, n));
            let head = name.starts_with("HEAD");
            let name = name.trim_start_matches("HEAD -> ").to_string();
            div()
                .flex_none()
                .max_w(px(190.))
                .truncate()
                .px(px(6.))
                .rounded(px(5.))
                .bg(if tag { theme.warning.opacity(0.16) } else { theme.selected })
                .text_size(px(11.))
                .text_color(if tag { theme.warning } else { theme.accent })
                .when(head, |d| d.font_weight(FontWeight::SEMIBOLD))
                .child(name)
        });
        let refs: Vec<_> = refs.collect();
        let side = self.compared.as_ref().map(|c| {
            let left = i < c.left;
            let name = if left { c.from.clone() } else { c.to.clone().unwrap_or_else(|| "HEAD".into()) };
            let name = if name.len() == 40 { name[..8].to_string() } else { name };
            div().w(px(120.)).flex_none().truncate().text_size(px(12.)).text_color(if left { theme.error } else { theme.added }).child(format!("only in {name}"))
        });
        let merge = commit.parents.len() > 1;
        let menu = commit.clone();
        list_row(i, self.selected == Some(i), cx)
            .rounded(px(0.))
            .children(self.draw_graph(i, &theme))
            .children(side)
            .children(refs)
            .child(div().flex_1().min_w(px(60.)).truncate().when(merge, |d| d.text_color(theme.muted)).child(commit.subject))
            .child(div().w(px(120.)).flex_none().truncate().text_size(px(12.)).text_color(theme.muted).child(commit.author))
            .child(div().w(px(116.)).flex_none().text_size(px(12.)).text_color(theme.faint).child(commit.when))
            .on_click(cx.listener(move |this, _, _, cx| this.select(i, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                this.select(i, cx);
                let _ = this.workspace.update(cx, |w, cx| w.commit_menu(menu.clone(), event.position, window, cx));
            }))
            .into_any_element()
    }
}

impl Render for LogPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let short = |r: &str| if r.len() == 40 { r[..8].to_string() } else { r.to_string() };
        let title = match (&self.compared, self.listed.as_ref().or(self.path.as_ref())) {
            (None, Some(_)) if self.listed.is_some() => self.listed.clone().unwrap_or_default(),
            (Some(c), _) => format!("{} compared with {}", c.to.as_deref().map_or("Files on disk".into(), short), short(&c.from)),
            (_, Some(path)) => format!("History of {path}"),
            _ => "Git Log".to_string(),
        };
        let narrowed = self.compared.is_some() || self.path.is_some() || self.listed.is_some();
        let header = panel_header(title, cx)
            .when(!narrowed, |d| {
                d.child(div().id("log-search").tooltip(|_, cx| tooltip("Also code:text for commits that added or removed it, author:name, branch:name, file:name, since:2w and until:3d".into(), cx)).w(px(250.)).h(px(26.)).px(px(8.)).flex().items_center().gap(px(6.)).rounded(px(6.)).border_1().border_color(theme.border).child(small_icon("search", theme.faint)).child(div().flex_1().min_w(px(0.)).child(self.filter.clone())))
                    .child(
                        div()
                            .id("all-branches")
                            .px(px(8.))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(12.))
                            .text_color(theme.muted)
                            .cursor_pointer()
                            .child(checkbox("all-box", self.all, cx))
                            .child("All branches")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.all = !this.all;
                                this.reload(Duration::ZERO, cx);
                            })),
                    )
            })
            .when(narrowed, |d| d.child(button("whole", "Whole log", false, cx).h(px(25.)).on_click(cx.listener(|this, _, _, cx| this.show(None, cx)))));
        let list = uniform_list("log", self.commits.len(), cx.processor(|this, range: Range<usize>, _, cx| range.map(|i| this.render_row(i, cx)).collect())).px(px(6.)).flex_1();
        let commit = self.selected.and_then(|i| self.commits.get(i)).filter(|_| self.compared.is_none()).cloned();
        let target = match (&self.compared, &commit) {
            (Some(c), _) => Some((c.from.clone(), c.to.clone())),
            (None, Some(commit)) => Some((format!("{}^", commit.hash), Some(commit.hash.clone()))),
            _ => None,
        };
        let details = target.map(|(from, to)| {
            let files = self.changes.iter().take(3000).enumerate().map(|(i, change)| {
                let (dir, name) = split_path(&change.path);
                let (from, to, path) = (from.clone(), to.clone(), change.path.clone());
                let menu = (commit.as_ref().map(|c| c.hash.clone()), change.path.clone());
                list_row(("file", i), false, cx)
                    .child(file_badge(self.project.read(cx).packs.for_path(change.path.as_ref()).as_deref(), cx))
                    .child(div().flex_none().max_w(relative(0.7)).truncate().text_color(theme.change(change.kind)).child(name.to_string()))
                    .child(div().flex_1().min_w(px(0.)).truncate().text_size(px(12.)).text_color(theme.faint).child(dir.to_string()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let _ = this.workspace.update(cx, |w, cx| w.diff_revisions(&from, to.as_deref(), &path, window, cx));
                    }))
                    .on_mouse_down(MouseButton::Right, cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        let (Some(hash), path) = menu.clone() else { return };
                        let _ = this.workspace.update(cx, |w, cx| w.commit_file_menu(hash, path, event.position, window, cx));
                    }))
            });
            let files: Vec<_> = files.collect();
            let head = match &commit {
                Some(c) => (c.subject.clone(), format!("{} by {}, {}", &c.hash[..8.min(c.hash.len())], c.author, c.when)),
                None => (format!("{} changed file{}", self.changes.len(), if self.changes.len() == 1 { "" } else { "s" }), String::new()),
            };
            div()
                .id("commit-files")
                .w(px(320.))
                .flex_none()
                .h_full()
                .px(px(6.))
                .border_l_1()
                .border_color(theme.border)
                .overflow_y_scroll()
                .child(div().px(px(8.)).py(px(10.)).text_size(px(13.)).child(head.0).when(!head.1.is_empty(), |d| d.child(div().pt(px(4.)).text_size(px(12.)).text_color(theme.muted).child(head.1))))
                .children(files)
        });
        let nothing = self.commits.is_empty().then(|| empty(if self.compared.is_some() { "Both have the same commits." } else { "No commits match." }, cx));
        let body = div().flex_1().min_w(px(0.)).h_full().flex().flex_col();
        let body = if let Some(nothing) = nothing { body.child(nothing) } else { body.child(list) };
        div().size_full().flex().flex_col().child(header).child(div().flex_1().min_h(px(0.)).flex().child(body).children(details))
    }
}
