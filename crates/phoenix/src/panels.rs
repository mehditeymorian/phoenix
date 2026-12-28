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
use phoenix_core::git::{self, Change, ChangeKind};
use phoenix_core::lsp::{Position, Severity};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;

pub fn list_row(id: impl Into<ElementId>, selected: bool, cx: &App) -> Stateful<Div> {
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

pub fn split_path(path: &str) -> (&str, &str) {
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
        let left_out = self.project.read(cx).left_out.clone();
        let count = paths.len();
        let done = format!("Committed {count} file{}{}", if count == 1 { "" } else { "s" }, if push { " and pushed" } else { "" });
        let task = self.project.update(cx, |p, cx| {
            p.git_command(
                done,
                move |repo| {
                    // Files with changes left out are committed as the text without those changes.
                    let (mut whole, mut parts) = (Vec::new(), Vec::new());
                    for path in paths {
                        let part = left_out.get(&path).and_then(|keys| {
                            let old = repo.text_at("HEAD", &path)?;
                            let new = std::fs::read_to_string(repo.root.join(&path)).ok()?;
                            let mut some_out = false;
                            let text = phoenix_core::vcs::apply_hunks(&old, &new, |h| {
                                let out = keys.contains(&git::hunk_key(h, &old, &new));
                                some_out |= out;
                                !out
                            });
                            some_out.then_some(text)
                        });
                        match part {
                            Some(text) => parts.push((path, text)),
                            None => whole.push(path),
                        }
                    }
                    repo.commit_parts(&whole, &parts, &message, amend)?;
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
                    this.project.update(cx, |p, _| p.left_out.clear());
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

impl CommitPanel {
    /// Shown instead of the commit form while a merge or rebase waits. Resolved files stay listed, and
    /// can be opened again, because two conflicts often need to be looked at together.
    fn render_operation(&self, git: &git::Status, header: Div, cx: &mut Context<Self>) -> Div {
        let theme = Theme::of(cx).clone();
        let left = git.conflicts.iter().filter(|c| !c.resolved).count();
        let title = git.operation.as_ref().map_or("Applying the stash left conflicts".to_string(), |o| o.title());
        let state = match (left, git.conflicts.len()) {
            (0, 0) => "No conflicts.".to_string(),
            (0, n) => format!("All {n} conflicts are resolved."),
            (left, n) => format!("{left} of {n} file{} to resolve.", if n == 1 { "" } else { "s" }),
        };
        let rows = git.conflicts.iter().enumerate().map(|(i, c)| {
            let (dir, name) = split_path(&c.path);
            let (open, undo, ours, theirs) = (c.path.clone(), c.path.clone(), c.path.clone(), c.path.clone());
            let (resolved, mergeable) = (c.resolved, c.mergeable());
            let pill = |id: &'static str, label: &'static str, tip: String| {
                let hover = theme.hover;
                div()
                    .id((id, i))
                    .flex_none()
                    .h(px(20.))
                    .px(px(7.))
                    .flex()
                    .items_center()
                    .rounded(px(5.))
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(11.5))
                    .hover(move |s| s.bg(hover))
                    .tooltip(move |_, cx| tooltip(tip.clone().into(), cx))
                    .child(label)
            };
            let sides = git.operation.as_ref().map_or(("your files".to_string(), "the stash".to_string()), |o| (o.ours.clone(), o.theirs.clone()));
            let gone = |ours: bool| if ours { c.code.starts_with('D') } else { c.code.ends_with('D') };
            let tip = |ours: bool| {
                let name = if ours { &sides.0 } else { &sides.1 };
                if gone(ours) { format!("Delete the file, as in {name}") } else { format!("Take the whole file from {name}") }
            };
            list_row(("conflict", i), false, cx)
                .h(px(44.))
                .child(icon(if resolved { "check" } else { "merge" }, if resolved { theme.added } else { theme.error }))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(div().truncate().line_height(px(17.)).when(resolved, |d| d.text_color(theme.muted)).child(name.to_string()))
                        .child(div().truncate().line_height(px(15.)).text_size(px(11.5)).text_color(theme.faint).child(if dir.is_empty() { c.describe().to_string() } else { format!("{}, {dir}", c.describe()) })),
                )
                .when(resolved, |d| {
                    d.child(pill("undo", "Undo", "Bring the conflict back".into()).on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        let _ = this.workspace.update(cx, |w, cx| w.unresolve(undo.clone(), cx));
                    })))
                })
                .when(!resolved, |d| {
                    d.child(pill("yours", "Yours", tip(true)).on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        let _ = this.workspace.update(cx, |w, cx| w.take_side(ours.clone(), true, window, cx));
                    })))
                    .child(pill("theirs", "Theirs", tip(false)).on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        let _ = this.workspace.update(cx, |w, cx| w.take_side(theirs.clone(), false, window, cx));
                    })))
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    let _ = this.workspace.update(cx, |w, cx| {
                        if !resolved && mergeable {
                            w.open_merge(&open, window, cx)
                        } else if resolved {
                            w.diff_with_head(&open, window, cx)
                        }
                    });
                }))
        });
        let rows: Vec<_> = rows.collect();
        let more = git.conflicts.iter().any(|c| !c.resolved && c.mergeable());
        let stepping = git.operation.as_ref().is_some_and(|o| o.kind != phoenix_core::vcs::OperationKind::Merge);
        let act = |f: fn(&mut Workspace, &mut Window, &mut Context<Workspace>)| {
            cx.listener(move |this: &mut Self, _: &ClickEvent, window, cx| {
                let _ = this.workspace.update(cx, |w, cx| f(w, window, cx));
            })
        };
        let buttons = div()
            .flex_none()
            .p(px(10.))
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .border_t_1()
            .border_color(theme.border)
            .child(button("continue", if more { "Resolve next" } else if stepping { "Continue" } else { "Finish merge" }, true, cx).when(left > 0 && !more, |d| d.opacity(0.5)).on_click(act(|w, window, cx| {
                if w.project.read(cx).git.conflicts.iter().any(|c| !c.resolved) {
                    w.next_conflict(window, cx);
                } else {
                    w.continue_operation(cx)
                }
            })))
            .when(stepping, |d| d.child(button("skip", "Skip commit", false, cx).on_click(act(|w, _, cx| w.skip_commit(cx)))))
            .child(button("abort", "Abort…", false, cx).on_click(act(|w, window, cx| w.abort_operation(window, cx))));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .flex_none()
                    .px(px(14.))
                    .pb(px(10.))
                    .child(div().text_size(px(13.)).line_height(px(19.)).child(title))
                    .child(div().text_size(px(12.)).text_color(if left > 0 { theme.error } else { theme.muted }).child(state)),
            )
            .child(div().id("conflicts").flex_1().min_h(px(0.)).px(px(6.)).overflow_y_scroll().children(rows))
            .when(git.operation.is_some(), |d| d.child(buttons))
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
        if git.operation.is_some() || !git.conflicts.is_empty() {
            return self.render_operation(&git, header, cx);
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
                            .when(this.project.read(cx).left_out.contains_key(&change.path), |d| d.child(div().flex_none().text_size(px(11.)).text_color(theme.accent).child("part")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.selected = Some(path.clone());
                                let conflict = this.project.read(cx).git.conflicts.iter().any(|c| c.path == path && !c.resolved && c.mergeable());
                                let _ = this.workspace.update(cx, |w, cx| if conflict { w.open_merge(&path, window, cx) } else { w.diff_with_head(&path, window, cx) });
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
