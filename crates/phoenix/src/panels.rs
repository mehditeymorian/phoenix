//! The smaller tool windows. Each is a view over the project model.
use crate::assets::CODE_FONT;
use crate::editor::{Editor, EditorEvent, Mode};
use crate::project::{Project, ProjectEvent};
use crate::theme::Theme;
use crate::ui::*;
use crate::workspace::Workspace;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use phoenix_core::dap::Variable;
use phoenix_core::git::{Change, ChangeKind, Commit};
use phoenix_core::lsp::{Position, Severity};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;

fn list_row(id: impl Into<ElementId>, selected: bool, cx: &App) -> Stateful<Div> {
    let theme = Theme::of(cx).clone();
    div()
        .id(id)
        .h(px(25.))
        .w_full()
        .px(px(8.))
        .flex()
        .items_center()
        .gap(px(7.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_size(px(13.))
        .when(selected, |d| d.bg(theme.selected))
        .when(!selected, |d| d.hover(move |s| s.bg(theme.hover)))
}

fn split_path(path: &str) -> (&str, &str) {
    path.rsplit_once('/').map_or(("", path), |(dir, name)| (dir, name))
}

// ---------------------------------------------------------------- commit

pub struct CommitPanel {
    project: Entity<Project>,
    workspace: WeakEntity<Workspace>,
    pub message: Entity<Editor>,
    /// Files whose tick differs from the default: on for tracked files, off for new ones.
    flipped: HashSet<String>,
    selected: Option<String>,
    amend: bool,
    busy: bool,
}

impl CommitPanel {
    pub fn new(project: Entity<Project>, workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&project, |_, _, event, cx| {
            if matches!(event, ProjectEvent::Git) {
                cx.notify();
            }
        })
        .detach();
        let message = Editor::simple(Mode::Text, "Commit message", window, cx);
        Self { project, workspace, message, flipped: HashSet::new(), selected: None, amend: false, busy: false }
    }

    fn takes(&self, change: &Change) -> bool {
        (change.kind != ChangeKind::Untracked) != self.flipped.contains(&change.path)
    }

    fn commit(&mut self, push: bool, window: &mut Window, cx: &mut Context<Self>) {
        let changes = &self.project.read(cx).git.changes;
        let paths: Vec<String> = changes.iter().filter(|c| self.takes(c)).map(|c| c.path.clone()).collect();
        let (message, amend) = (self.message.read(cx).text(cx), self.amend);
        if paths.is_empty() && !amend {
            return;
        }
        self.busy = true;
        let count = paths.len();
        let done = format!("Committed {count} file{}{}", if count == 1 { "" } else { "s" }, if push { " and pushed" } else { "" });
        let task = self.project.update(cx, |p, cx| {
            p.git_command(
                done,
                move |repo| {
                    repo.commit(&paths, &message, amend)?;
                    if push { repo.push() } else { Ok(()) }
                },
                cx,
            )
        });
        cx.spawn_in(window, async move |this, cx| {
            let ok = task.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                if ok {
                    this.amend = false;
                    this.message.update(cx, |m, cx| m.set_value("", cx));
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn rollback(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(change) = self.selected.as_ref().and_then(|s| self.project.read(cx).git.changes.iter().find(|c| c.path == *s).cloned()) else { return };
        let project = self.project.clone();
        let text = format!("Discard your changes to {}? They cannot be recovered.", change.path);
        let _ = self.workspace.update(cx, |w, cx| {
            w.confirm("Rollback", &text, "Discard changes", window, cx, move |_, _, cx| {
                let change = change.clone();
                project.update(cx, |p, cx| p.git_command("Changes discarded".into(), move |repo| repo.rollback(&[change]), cx)).detach();
            })
        });
    }
}

impl Render for CommitPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let git = self.project.read(cx).git.clone();
        let has_repo = self.project.read(cx).repo.is_some();
        let header = panel_header("Commit", cx)
            .child(icon_button("rollback", "rollback", "Discard changes to the selected file", cx).on_click(cx.listener(|this, _, window, cx| this.rollback(window, cx))))
            .child(icon_button("refresh", "refresh", "Refresh", cx).on_click(cx.listener(|this, _, _, cx| this.project.update(cx, |p, cx| p.refresh_git(cx)))));
        if !has_repo {
            return div().size_full().flex().flex_col().child(header).child(empty("This folder is not a git repository.", cx));
        }
        let included = git.changes.iter().filter(|c| self.takes(c)).count();
        let all = included == git.changes.len();
        let changes: Vec<Change> = git.changes.clone();
        let top = div()
            .h(px(28.))
            .px(px(14.))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(12.))
            .text_color(theme.muted)
            .child(checkbox("all", all && !changes.is_empty(), cx).on_click(cx.listener(move |this, _, _, cx| {
                let changes = this.project.read(cx).git.changes.clone();
                this.flipped = changes.into_iter().filter(|c| (c.kind == ChangeKind::Untracked) != all).map(|c| c.path).collect();
                cx.notify();
            })))
            .child(format!("{included} of {} files", changes.len()));
        let files = uniform_list(
            "changes",
            changes.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let theme = Theme::of(cx).clone();
                range
                    .map(|i| {
                        let change = changes[i].clone();
                        let (dir, name) = split_path(&change.path);
                        let path = change.path.clone();
                        let toggle = change.path.clone();
                        list_row(i, this.selected.as_ref() == Some(&change.path), cx)
                            .child(checkbox(("in", i), this.takes(&change), cx).on_click(cx.listener(move |this, _, _, cx| {
                                if !this.flipped.remove(&toggle) {
                                    this.flipped.insert(toggle.clone());
                                }
                                cx.stop_propagation();
                                cx.notify();
                            })))
                            .child(file_badge(this.project.read(cx).packs.for_path(change.path.as_ref()).as_deref(), cx))
                            .child(
                                div()
                                    .flex_none()
                                    .max_w(relative(0.7))
                                    .truncate()
                                    .text_color(theme.change(change.kind))
                                    .when(change.kind == ChangeKind::Deleted, |d| d.line_through())
                                    .child(name.to_string()),
                            )
                            .child(div().flex_1().min_w(px(0.)).truncate().text_size(px(12.)).text_color(theme.faint).child(dir.to_string()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.selected = Some(path.clone());
                                let _ = this.workspace.update(cx, |w, cx| w.diff_with_head(&path, window, cx));
                                cx.notify();
                            }))
                            .into_any_element()
                    })
                    .collect()
            }),
        ).px(px(6.))
        .flex_1();
        let amend = self.amend;
        let ready = !self.busy && (included > 0 || amend);
        let bottom = div()
            .flex_none()
            .p(px(10.))
            .flex()
            .flex_col()
            .gap(px(9.))
            .border_t_1()
            .border_color(theme.border)
            .child(
                div()
                    .id("message")
                    .h(px(92.))
                    .p(px(9.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.editor)
                    .child(self.message.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(button("commit", if self.busy { "Committing…" } else { "Commit" }, true, cx).when(!ready, |d| d.opacity(0.5)).on_click(cx.listener(move |this, _, window, cx| {
                        if ready {
                            this.commit(false, window, cx)
                        }
                    })))
                    .child(button("commit-push", "Commit and Push", false, cx).when(!ready, |d| d.opacity(0.5)).on_click(cx.listener(move |this, _, window, cx| {
                        if ready {
                            this.commit(true, window, cx)
                        }
                    })))
                    .child(
                        div()
                            .id("amend")
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(12.))
                            .text_color(theme.muted)
                            .cursor_pointer()
                            .child(checkbox("amend-box", amend, cx))
                            .child("Amend")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.amend = !this.amend;
                                cx.notify();
                            })),
                    ),
            );
        let list = if git.changes.is_empty() { empty("No changes since the last commit.", cx).into_any_element() } else { files.into_any_element() };
        div().size_full().flex().flex_col().child(header).child(top).child(div().flex_1().min_h(px(0.)).flex().flex_col().child(list)).child(bottom)
    }
}

// ---------------------------------------------------------------- find results and usages

#[derive(Clone)]
pub struct Hit {
    pub path: PathBuf,
    pub start: Position,
    pub text: String,
    pub range: Range<usize>,
}

enum HitRow {
    File(PathBuf, usize),
    Hit(usize),
}

pub struct FindPanel {
    project: Entity<Project>,
    workspace: WeakEntity<Workspace>,
    pub title: String,
    hits: Vec<Hit>,
    rows: Vec<HitRow>,
    closed: HashSet<PathBuf>,
    selected: usize,
}

impl FindPanel {
    pub fn new(project: Entity<Project>, workspace: WeakEntity<Workspace>) -> Self {
        Self { project, workspace, title: String::new(), hits: Vec::new(), rows: Vec::new(), closed: HashSet::new(), selected: usize::MAX }
    }

    pub fn show(&mut self, title: String, mut hits: Vec<Hit>, cx: &mut Context<Self>) {
        hits.sort_by(|a, b| a.path.cmp(&b.path).then(a.start.cmp(&b.start)));
        self.title = title;
        self.hits = hits;
        self.closed.clear();
        self.selected = usize::MAX;
        self.arrange(cx);
    }

    fn arrange(&mut self, cx: &mut Context<Self>) {
        self.rows.clear();
        for (i, hit) in self.hits.iter().enumerate() {
            if i == 0 || self.hits[i - 1].path != hit.path {
                let count = self.hits[i..].iter().take_while(|h| h.path == hit.path).count();
                self.rows.push(HitRow::File(hit.path.clone(), count));
            }
            if !self.closed.contains(&hit.path) {
                self.rows.push(HitRow::Hit(i));
            }
        }
        cx.notify();
    }
}

impl Render for FindPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = if self.title.is_empty() { "Find".to_string() } else { format!("{}: {} result{}", self.title, self.hits.len(), if self.hits.len() == 1 { "" } else { "s" }) };
        let header = panel_header(title, cx);
        if self.hits.is_empty() {
            return div().size_full().flex().flex_col().child(header).child(empty("Usages and pinned searches appear here.", cx));
        }
        let list = uniform_list(
            "hits",
            self.rows.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                let theme = Theme::of(cx).clone();
                range
                    .map(|i| match &this.rows[i] {
                        HitRow::File(path, count) => {
                            let relative = this.project.read(cx).relative(path);
                            let (dir, name) = split_path(&relative);
                            let toggle = path.clone();
                            list_row(i, false, cx)
                                .child(small_icon(if this.closed.contains(path) { "right" } else { "down" }, theme.muted).size(px(12.)))
                                .child(file_badge(this.project.read(cx).packs.for_path(path).as_deref(), cx))
                                .child(div().flex_none().font_weight(FontWeight::MEDIUM).child(name.to_string()))
                                .child(div().text_size(px(12.)).text_color(theme.faint).child(count.to_string()))
                                .child(div().flex_1().min_w(px(0.)).truncate().text_size(px(12.)).text_color(theme.faint).child(dir.to_string()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.closed.remove(&toggle) {
                                        this.closed.insert(toggle.clone());
                                    }
                                    this.arrange(cx);
                                }))
                                .into_any_element()
                        }
                        HitRow::Hit(at) => {
                            let hit = this.hits[*at].clone();
                            let lead = hit.text.len() - hit.text.trim_start().len();
                            let lead = lead.min(hit.range.start);
                            let text = hit.text[lead..].replace('\t', " ");
                            let marked = hit.range.start - lead..(hit.range.end - lead).min(text.len());
                            let style = HighlightStyle { background_color: Some(theme.warning.opacity(0.25)), ..Default::default() };
                            let marks = (marked.start < marked.end && text.is_char_boundary(marked.start) && text.is_char_boundary(marked.end)).then_some((marked, style));
                            list_row(i, this.selected == i, cx)
                                .pl(px(40.))
                                .child(div().w(px(44.)).flex_none().text_right().text_size(px(12.)).text_color(theme.faint).child((hit.start.line + 1).to_string()))
                                .child(div().flex_1().min_w(px(0.)).truncate().font_family(CODE_FONT).text_size(px(12.)).child(StyledText::new(text).with_highlights(marks)))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.selected = i;
                                    let _ = this.workspace.update(cx, |w, cx| w.open_path(&hit.path, Some(hit.start), true, window, cx));
                                    cx.notify();
                                }))
                                .into_any_element()
                        }
                    })
                    .collect()
            }),
        ).px(px(6.))
        .flex_1();
        div().size_full().flex().flex_col().child(header).child(list)
    }
}

// ---------------------------------------------------------------- problems

pub struct ProblemsPanel {
    project: Entity<Project>,
    workspace: WeakEntity<Workspace>,
}

impl ProblemsPanel {
    pub fn new(project: Entity<Project>, workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        cx.observe(&project, |_, _, cx| cx.notify()).detach();
        Self { project, workspace }
    }
}

impl Render for ProblemsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        enum Entry {
            File(PathBuf, usize),
            Problem(PathBuf, phoenix_core::lsp::Diagnostic),
        }
        let mut rows = Vec::new();
        for (path, items) in &self.project.read(cx).diagnostics {
            let shown: Vec<_> = items.iter().filter(|d| d.severity <= Severity::Warning).cloned().collect();
            if !shown.is_empty() {
                rows.push(Entry::File(path.clone(), shown.len()));
                rows.extend(shown.into_iter().map(|d| Entry::Problem(path.clone(), d)));
            }
        }
        let header = panel_header("Problems", cx);
        if rows.is_empty() {
            let text = if self.project.read(cx).engines.is_empty() { "No problems known. Language servers start with your first edit." } else { "No problems found." };
            return div().size_full().flex().flex_col().child(header).child(empty(text, cx));
        }
        let list = uniform_list(
            "problems",
            rows.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let theme = Theme::of(cx).clone();
                range
                    .map(|i| match &rows[i] {
                        Entry::File(path, count) => {
                            let relative = this.project.read(cx).relative(path);
                            let (dir, name) = split_path(&relative);
                            list_row(i, false, cx)
                                .child(file_badge(this.project.read(cx).packs.for_path(path).as_deref(), cx))
                                .child(div().flex_none().font_weight(FontWeight::MEDIUM).child(name.to_string()))
                                .child(div().text_size(px(12.)).text_color(theme.faint).child(count.to_string()))
                                .child(div().flex_1().min_w(px(0.)).truncate().text_size(px(12.)).text_color(theme.faint).child(dir.to_string()))
                                .into_any_element()
                        }
                        Entry::Problem(path, d) => {
                            let (path, start, color) = (path.clone(), d.start, theme.severity(d.severity));
                            list_row(i, false, cx)
                                .pl(px(30.))
                                .child(icon(if d.severity == Severity::Error { "problems" } else { "warning" }, color))
                                .child(div().flex_1().min_w(px(0.)).truncate().child(d.message.replace('\n', " ")))
                                .child(div().flex_none().text_size(px(12.)).text_color(theme.faint).child(format!("{} :{}", d.source, d.start.line + 1)))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let _ = this.workspace.update(cx, |w, cx| w.open_path(&path, Some(start), true, window, cx));
                                }))
                                .into_any_element()
                        }
                    })
                    .collect()
            }),
        ).px(px(6.))
        .flex_1();
        div().size_full().flex().flex_col().child(header).child(list)
    }
}

// ---------------------------------------------------------------- structure

pub struct StructurePanel {
    workspace: WeakEntity<Workspace>,
}

impl StructurePanel {
    pub fn new(workspace: WeakEntity<Workspace>) -> Self {
        Self { workspace }
    }
}

impl Render for StructurePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let header = panel_header("Structure", cx);
        let editor = self.workspace.upgrade().and_then(|w| w.read(cx).active_editor());
        let Some(editor) = editor else { return div().size_full().flex().flex_col().child(header).child(empty("Open a file to see its structure.", cx)) };
        let symbols = editor.read(cx).buffer.read(cx).symbols.clone();
        if symbols.is_empty() {
            return div().size_full().flex().flex_col().child(header).child(empty("Nothing to outline in this file.", cx));
        }
        let line = editor.read(cx).position(cx).line;
        let current = symbols.iter().rposition(|s| s.line <= line && line <= s.end_line);
        let list = uniform_list(
            "structure",
            symbols.len(),
            cx.processor(move |_, range: Range<usize>, _, cx| {
                let theme = Theme::of(cx).clone();
                range
                    .map(|i| {
                        let s = symbols[i].clone();
                        let at = Position { line: s.line, column: s.column };
                        let editor = editor.clone();
                        let owner = if s.depth == 0 && !s.container.is_empty() { s.container.clone() } else { String::new() };
                        list_row(i, current == Some(i), cx)
                            .pl(px(8. + s.depth as f32 * 15.))
                            .child(symbol_badge(s.kind, cx))
                            .child(div().flex_none().max_w(relative(0.75)).truncate().child(s.name.clone()))
                            .child(div().flex_1().min_w(px(0.)).truncate().text_size(px(12.)).text_color(theme.faint).child(owner))
                            .on_click(cx.listener(move |_, _, window, cx| {
                                editor.update(cx, |e, cx| e.go_to(at, cx));
                                let focus = editor.read(cx).focus.clone();
                                window.focus(&focus, cx);
                                cx.notify();
                            }))
                            .into_any_element()
                    })
                    .collect()
            }),
        ).px(px(6.))
        .flex_1();
        div().size_full().flex().flex_col().child(header).child(list)
    }
}

// ---------------------------------------------------------------- git log

pub struct LogPanel {
    project: Entity<Project>,
    workspace: WeakEntity<Workspace>,
    commits: Vec<Commit>,
    pub path: Option<String>,
    selected: Option<usize>,
    changes: Vec<Change>,
    loading: Task<()>,
}

impl LogPanel {
    pub fn new(project: Entity<Project>, workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&project, |this: &mut Self, _, event, cx| {
            if matches!(event, ProjectEvent::Git) && !this.commits.is_empty() {
                this.reload(cx);
            }
        })
        .detach();
        Self { project, workspace, commits: Vec::new(), path: None, selected: None, changes: Vec::new(), loading: Task::ready(()) }
    }

    pub fn show(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        self.path = path;
        self.selected = None;
        self.changes.clear();
        self.reload(cx);
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.project.read(cx).repo.clone() else { return };
        let path = self.path.clone();
        self.loading = cx.spawn(async move |this, cx| {
            let commits = cx.background_executor().spawn(async move { repo.log(500, path.as_deref()) }).await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                this.commits = commits;
                cx.notify();
            });
        });
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = Some(index);
        let (Some(repo), Some(commit)) = (self.project.read(cx).repo.clone(), self.commits.get(index).cloned()) else { return };
        self.loading = cx.spawn(async move |this, cx| {
            let changes = cx.background_executor().spawn(async move { repo.commit_changes(&commit.hash) }).await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                this.changes = changes;
                cx.notify();
            });
        });
        cx.notify();
    }
}

impl Render for LogPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let title = self.path.as_ref().map_or("Git Log".to_string(), |p| format!("History of {p}"));
        let header = panel_header(title, cx).when(self.path.is_some(), |d| {
            d.child(button("all-commits", "Whole project", false, cx).on_click(cx.listener(|this, _, _, cx| this.show(None, cx))))
        });
        let list = uniform_list(
            "log",
            self.commits.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                let theme = Theme::of(cx).clone();
                range
                    .map(|i| {
                        let commit = this.commits[i].clone();
                        let refs = commit.refs.split(", ").filter(|r| !r.is_empty()).map(|r| {
                            let name = r.trim_start_matches("HEAD -> ").trim_start_matches("tag: ").to_string();
                            div().flex_none().px(px(6.)).rounded(px(5.)).bg(theme.selected).text_size(px(11.)).text_color(theme.accent).child(name)
                        });
                        let refs: Vec<_> = refs.collect();
                        list_row(i, this.selected == Some(i), cx)
                            .child(div().size(px(7.)).flex_none().rounded_full().bg(theme.accent.opacity(0.7)))
                            .child(div().min_w(px(0.)).truncate().child(commit.subject.clone()))
                            .children(refs)
                            .child(div().flex_1())
                            .child(div().w(px(130.)).flex_none().truncate().text_size(px(12.)).text_color(theme.muted).child(commit.author.clone()))
                            .child(div().w(px(120.)).flex_none().text_size(px(12.)).text_color(theme.faint).child(commit.when.clone()))
                            .on_click(cx.listener(move |this, _, _, cx| this.select(i, cx)))
                            .into_any_element()
                    })
                    .collect()
            }),
        ).px(px(6.))
        .flex_1();
        let details = self.selected.and_then(|i| self.commits.get(i)).map(|commit| {
            let hash = commit.hash.clone();
            let files = self.changes.iter().enumerate().map(|(i, change)| {
                let (dir, name) = split_path(&change.path);
                let (hash, path) = (hash.clone(), change.path.clone());
                list_row(("file", i), false, cx)
                    .child(file_badge(self.project.read(cx).packs.for_path(change.path.as_ref()).as_deref(), cx))
                    .child(div().flex_none().max_w(relative(0.7)).truncate().text_color(theme.change(change.kind)).child(name.to_string()))
                    .child(div().flex_1().min_w(px(0.)).truncate().text_size(px(12.)).text_color(theme.faint).child(dir.to_string()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let _ = this.workspace.update(cx, |w, cx| w.diff_commit(&hash, &path, window, cx));
                    }))
            });
            div()
                .id("commit-files")
                .w(px(340.))
                .flex_none()
                .h_full()
                .border_l_1()
                .border_color(theme.border)
                .overflow_y_scroll()
                .child(div().px(px(14.)).py(px(10.)).text_size(px(13.)).child(commit.subject.clone()).child(
                    div().pt(px(4.)).text_size(px(12.)).text_color(theme.muted).child(format!("{} by {}, {}", &commit.hash[..8.min(commit.hash.len())], commit.author, commit.when)),
                ))
                .children(files)
        });
        div().size_full().flex().flex_col().child(header).child(div().flex_1().min_h(px(0.)).flex().child(div().flex_1().min_w(px(0.)).h_full().flex().flex_col().child(list)).children(details))
    }
}

// ---------------------------------------------------------------- debugger

pub struct DebugPanel {
    project: Entity<Project>,
    children: HashMap<i64, Vec<Variable>>,
    scopes: Vec<Variable>,
    open: HashSet<String>,
    frame: Option<i64>,
    lines: Vec<String>,
    partial: bool,
    watches: Vec<(String, String)>,
    evaluate: Entity<Editor>,
    console: UniformListScrollHandle,
}

impl DebugPanel {
    pub fn new(project: Entity<Project>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&project, |this: &mut Self, _, event, cx| match event {
            ProjectEvent::Debug => this.sync(cx),
            ProjectEvent::DebugOutput(text) => this.print(text, cx),
            _ => {}
        })
        .detach();
        let evaluate = Editor::field("Evaluate an expression", window, cx);
        cx.subscribe(&evaluate, |this: &mut Self, field, event, cx| {
            if matches!(event, EditorEvent::Confirm) {
                let text = field.read(cx).text(cx);
                this.eval(text, cx);
            }
        })
        .detach();
        Self {
            project,
            children: HashMap::new(),
            scopes: Vec::new(),
            open: HashSet::new(),
            frame: None,
            lines: Vec::new(),
            partial: false,
            watches: Vec::new(),
            evaluate,
            console: UniformListScrollHandle::new(),
        }
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.partial = false;
    }

    fn print(&mut self, text: &str, cx: &mut Context<Self>) {
        for piece in text.split_inclusive('\n') {
            let line = piece.trim_end_matches(['\n', '\r']).replace('\t', "    ");
            if self.partial && let Some(last) = self.lines.last_mut() {
                last.push_str(&line);
            } else {
                self.lines.push(line);
            }
            self.partial = !piece.ends_with('\n');
        }
        let extra = self.lines.len().saturating_sub(20_000);
        self.lines.drain(..extra);
        self.console.scroll_to_bottom();
        cx.notify();
    }

    fn sync(&mut self, cx: &mut Context<Self>) {
        let state = self.project.read(cx).debug.as_ref().map(|d| (d.session.clone(), d.frames.get(d.frame).map(|f| f.id), d.paused.is_some()));
        let Some((session, frame, paused)) = state else {
            self.scopes.clear();
            self.children.clear();
            self.frame = None;
            return cx.notify();
        };
        if !paused {
            self.frame = None;
            return cx.notify();
        }
        if self.frame == frame {
            return cx.notify();
        }
        self.frame = frame;
        self.children.clear();
        self.watches.iter_mut().for_each(|w| w.1 = "…".into());
        let Some(frame) = frame else { return };
        let answer = ask(|reply| session.scopes(frame, reply));
        cx.spawn(async move |this, cx| {
            if let Ok(scopes) = answer.await {
                let _ = this.update(cx, |this, cx| {
                    for scope in &scopes {
                        this.open.insert(scope.name.clone());
                        this.load(scope.reference, cx);
                    }
                    this.scopes = scopes;
                    cx.notify();
                });
            }
        })
        .detach();
        for i in 0..self.watches.len() {
            self.refresh_watch(i, cx);
        }
        cx.notify();
    }

    fn load(&mut self, reference: i64, cx: &mut Context<Self>) {
        if reference == 0 || self.children.contains_key(&reference) {
            return;
        }
        let Some(session) = self.project.read(cx).debug.as_ref().map(|d| d.session.clone()) else { return };
        let answer = ask(|reply| session.variables(reference, reply));
        cx.spawn(async move |this, cx| {
            if let Ok(variables) = answer.await {
                let _ = this.update(cx, |this, cx| {
                    this.children.insert(reference, variables);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn eval(&mut self, text: String, cx: &mut Context<Self>) {
        if !text.trim().is_empty() {
            self.watches.push((text, "…".into()));
            self.evaluate.update(cx, |e, cx| e.set_value("", cx));
            self.refresh_watch(self.watches.len() - 1, cx);
        }
    }

    fn refresh_watch(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(session) = self.project.read(cx).debug.as_ref().map(|d| d.session.clone()) else { return };
        let (expression, frame) = (self.watches[index].0.clone(), self.frame);
        let answer = ask(|reply| session.evaluate(&expression, frame, reply));
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(watch) = this.watches.get_mut(index).filter(|w| w.0 == expression) {
                    watch.1 = match result {
                        Ok(Ok(value)) => value.value,
                        Ok(Err(error)) => format!("{error:#}"),
                        Err(_) => "not available".into(),
                    };
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn rows(&self) -> Vec<(usize, String, Variable)> {
        fn walk(panel: &DebugPanel, list: &[Variable], depth: usize, prefix: &str, out: &mut Vec<(usize, String, Variable)>) {
            for item in list {
                let key = if prefix.is_empty() { item.name.clone() } else { format!("{prefix}/{}", item.name) };
                out.push((depth, key.clone(), item.clone()));
                if panel.open.contains(&key)
                    && depth < 24
                    && let Some(children) = panel.children.get(&item.reference)
                {
                    walk(panel, children, depth + 1, &key, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(self, &self.scopes, 0, "", &mut out);
        out
    }
}

impl Render for DebugPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let project = self.project.read(cx);
        let (title, frames, frame, paused, active) = match &project.debug {
            Some(d) => (d.name.clone(), d.frames.clone(), d.frame, d.paused.clone(), true),
            None => ("Debug".into(), Vec::new(), 0, None, false),
        };
        let stopped = paused.is_some();
        let step = |id: &'static str, glyph: &str, tip: &str, command: &'static str, on: bool, cx: &mut Context<Self>| {
            icon_button(id, glyph, tip.to_string(), cx).when(!on, |d| d.opacity(0.35)).on_click(cx.listener(move |this, _, _, cx| {
                if on {
                    this.project.update(cx, |p, cx| p.debug_step(command, cx))
                }
            }))
        };
        let header = panel_header(match &paused {
            Some(reason) => format!("{title}, {reason}"),
            None if active => format!("{title}, running"),
            None => title,
        }, cx)
        .child(step("resume", "resume", "Resume (F9)", "continue", stopped, cx))
        .child(step("pause", "pause", "Pause", "pause", active && !stopped, cx))
        .child(step("over", "step-over", "Step over (F8)", "next", stopped, cx))
        .child(step("into", "step-into", "Step into (F7)", "stepIn", stopped, cx))
        .child(step("out", "step-out", "Step out (Shift+F8)", "stepOut", stopped, cx))
        .child(icon_button("stop", "stop", "Stop", cx).when(!active, |d| d.opacity(0.35)).on_click(cx.listener(|this, _, _, cx| this.project.update(cx, |p, cx| p.stop_debugging(cx)))));
        let stack = div().id("frames").px(px(6.)).w(px(270.)).flex_none().h_full().overflow_y_scroll().py(px(4.)).children(frames.iter().enumerate().map(|(i, f)| {
            let place = f.path.as_ref().and_then(|p| p.file_name()).map(|n| format!("{}:{}", n.to_string_lossy(), f.line + 1)).unwrap_or_default();
            let name = f.name.rsplit('/').next().unwrap_or(&f.name).to_string();
            list_row(("frame", i), i == frame, cx)
                .child(div().min_w(px(0.)).flex_1().truncate().child(name))
                .child(div().flex_none().text_size(px(12.)).text_color(theme.faint).child(place))
                .on_click(cx.listener(move |this, _, _, cx| this.project.update(cx, |p, cx| p.select_frame(i, cx))))
        }));
        let watches = self.watches.iter().enumerate().map(|(i, (name, value))| {
            list_row(("watch", i), false, cx)
                .font_family(CODE_FONT)
                .text_size(px(12.))
                .child(div().flex_none().text_color(theme.accent).child(name.clone()))
                .child(div().flex_1().min_w(px(0.)).truncate().child(value.clone()))
                .child(small_icon("close", theme.faint))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.watches.remove(i);
                    cx.notify();
                }))
        });
        let watches: Vec<_> = watches.collect();
        let rows = self.rows();
        let variables = div()
            .id("variables")
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .flex_col()
            .border_x_1()
            .border_color(theme.border)
            .child(div().h(px(34.)).flex_none().px(px(14.)).flex().items_center().border_b_1().border_color(theme.border).child(self.evaluate.clone()))
            .child(div().id("values").px(px(6.)).flex_1().min_h(px(0.)).overflow_y_scroll().py(px(4.)).children(watches).children(rows.into_iter().take(1500).enumerate().map(|(i, (depth, key, v))| {
                let expandable = v.reference != 0;
                let open = self.open.contains(&key);
                let reference = v.reference;
                list_row(("variable", i), false, cx)
                    .pl(px(8. + depth as f32 * 14.))
                    .font_family(CODE_FONT)
                    .text_size(px(12.))
                    .child(if expandable { small_icon(if open { "down" } else { "right" }, theme.muted).size(px(12.)).into_any_element() } else { div().size(px(12.)).into_any_element() })
                    .child(div().flex_none().text_color(if depth == 0 { theme.muted } else { theme.code(phoenix_core::pack::Style::Field) }).child(v.name.clone()))
                    .child(div().min_w(px(0.)).truncate().child(v.value.replace('\n', " ")))
                    .child(div().flex_1().min_w(px(0.)).truncate().text_right().text_color(theme.faint).child(v.kind.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if expandable {
                            if !this.open.remove(&key) {
                                this.open.insert(key.clone());
                                this.load(reference, cx);
                            }
                            cx.notify();
                        }
                    }))
            })));
        let output = uniform_list(
            "console",
            self.lines.len(),
            cx.processor(|this, range: Range<usize>, _, _| range.map(|i| div().h(px(18.)).px(px(12.)).whitespace_nowrap().child(this.lines[i].clone()).into_any_element()).collect()),
        )
        .track_scroll(&self.console)
        .flex_1()
        .h_full()
        .font_family(CODE_FONT)
        .text_size(px(12.));
        div().size_full().flex().flex_col().child(header).child(div().flex_1().min_h(px(0.)).flex().border_t_1().border_color(theme.border).child(stack).child(variables).child(output))
    }
}
