//! The smaller tool windows. Each is a view over the project model.
use crate::assets::CODE_FONT;
use crate::editor::{Editor, Mode};
use crate::project::{Project, ProjectEvent};
use crate::theme::Theme;
use crate::ui::*;
use crate::workspace::Workspace;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use phoenix_core::git::{self, Change, ChangeKind};
use phoenix_core::lsp::{Position, Severity};
use phoenix_core::resolve::{self, Outlook};
use phoenix_core::undo::Risk;
use phoenix_core::vcs::Outcome;
use std::collections::{BTreeMap, HashMap, HashSet};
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
    /// What is known about each file with conflicts.
    outlooks: BTreeMap<String, Outlook>,
    looking: Task<()>,
    /// Files that rules settled, and why they could.
    pub settled: HashMap<String, Vec<String>>,
}

impl CommitPanel {
    pub fn new(project: Entity<Project>, workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&project, |this: &mut Self, _, event, cx| {
            if matches!(event, ProjectEvent::Git | ProjectEvent::Conflicts) {
                this.look_ahead(cx);
                cx.notify();
            }
        })
        .detach();
        let message = Editor::simple(Mode::Text, "Commit message", window, cx);
        Self { project, workspace, message, flipped: HashSet::new(), selected: None, amend: false, busy: false, outlooks: BTreeMap::new(), looking: Task::ready(()), settled: HashMap::new() }
    }

    /// Finds out how much of the conflicts can be settled without anybody.
    fn look_ahead(&mut self, cx: &mut Context<Self>) {
        let project = self.project.read(cx);
        let open: Vec<String> = project.git.conflicts.iter().filter(|c| !c.resolved && c.mergeable()).map(|c| c.path.clone()).collect();
        let (Some(repo), packs) = (project.repo.clone().filter(|_| !open.is_empty()), project.packs.clone()) else {
            self.outlooks.clear();
            if self.project.read(cx).git.conflicts.is_empty() {
                self.settled.clear();
            }
            return;
        };
        self.looking = cx.spawn(async move |this, cx| {
            let work = async move { open.into_iter().take(200).filter_map(|path| Some((path.clone(), repo.outlook(Some(&packs), &path).ok()?))).collect() };
            let found = cx.background_executor().spawn(work).await;
            let _ = this.update(cx, |this, cx| {
                this.outlooks = found;
                cx.notify();
            });
        });
    }

    fn takes(&self, change: &Change) -> bool {
        (change.kind != ChangeKind::Untracked) != self.flipped.contains(&change.path)
    }

    /// Paths ticked for the next commit.
    pub fn chosen(&self, cx: &App) -> Vec<String> {
        self.project.read(cx).git.changes.iter().filter(|c| self.takes(c)).map(|c| c.path.clone()).collect()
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
        let done = format!("Committed {count} file{}", if count == 1 { "" } else { "s" });
        let task = self.project.update(cx, |p, cx| {
            p.git_operation(
                done,
                Risk::Commit,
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
                    Ok(Outcome::Done)
                },
                cx,
            )
        });
        cx.spawn_in(window, async move |this, cx| {
            let ok = task.await.is_some();
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                if ok {
                    if push {
                        let _ = this.workspace.update(cx, |w, cx| w.push_asking(window, cx));
                    }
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
        let text = format!("Discard your changes to {}? Undo brings them back.", change.path);
        let _ = self.workspace.update(cx, |w, cx| {
            w.confirm("Rollback", &text, "Discard changes", window, cx, move |_, _, cx| {
                let change = change.clone();
                project.update(cx, |p, cx| p.git_operation("Changes discarded".into(), Risk::Files(vec![change.clone()]), move |repo| repo.rollback(&[change]).map(|_| Outcome::Done), cx)).detach();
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
            let outlook = self.outlooks.get(&c.path).cloned().filter(|_| !resolved);
            let easy = outlook.as_ref().is_some_and(|o| o.remembered || o.total > 0 && o.sure == o.total);
            let command = resolve::generated(&c.path).filter(|_| !resolved && mergeable);
            let (take, again) = (c.path.clone(), c.path.clone());
            let state = match (&outlook, self.settled.get(&c.path).filter(|_| resolved)) {
                (_, Some(why)) => { let mut seen = HashSet::new(); why.iter().filter(|w| seen.insert(w.as_str())).cloned().collect::<Vec<_>>().join(". ") }
                (Some(o), _) if o.remembered => "resolved like last time".into(),
                (Some(o), _) if o.edited => "no markers left in it".into(),
                (Some(o), _) if o.total > 0 => {
                    let count = if o.total == 1 { "1 conflict".to_string() } else { format!("{} conflicts", o.total) };
                    match (o.sure, o.answered) {
                        (s, _) if s == o.total => "settles itself".into(),
                        (_, 0) => count,
                        (_, a) => format!("{count}, {a} hint{}", if a == 1 { "" } else { "s" }),
                    }
                }
                _ => c.describe().to_string(),
            };
            let pill = |id: &'static str, label: &'static str, tip: String| {
                let hover = theme.hover;
                div()
                    .id((id, i))
                    .flex_none()
                    .h(px(20.))
                    .px(px(5.))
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
                .child(icon(if resolved { "check" } else if easy { "wand" } else { "merge" }, if resolved { theme.added } else if easy { theme.accent } else { theme.error }))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(div().truncate().line_height(px(17.)).when(resolved, |d| d.text_color(theme.muted)).child(name.to_string()))
                        .child(div().id(("about", i)).truncate().line_height(px(15.)).text_size(px(11.5)).text_color(theme.faint).tooltip({ let state = SharedString::from(state.clone()); move |_, cx| tooltip(state.clone(), cx) }).child(if dir.is_empty() || self.settled.contains_key(&c.path) { state } else { format!("{state}, {dir}") })),
                )
                .when(resolved, |d| {
                    d.child(pill("undo", "Undo", "Bring the conflict back".into()).on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        let _ = this.workspace.update(cx, |w, cx| w.unresolve(undo.clone(), cx));
                    })))
                })
                .when(outlook.as_ref().is_some_and(|o| o.edited || o.remembered), |d| {
                    d.child(pill("as-is", "Accept", "Take the file as it is on disk".into()).on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        let _ = this.workspace.update(cx, |w, cx| w.accept_file(take.clone(), window, cx));
                    })))
                })
                .children(command.map(|command| {
                    pill("again", "Rewrite…", format!("A tool writes this file. Run {command}")).on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        let _ = this.workspace.update(cx, |w, cx| w.regenerate(again.clone(), window, cx));
                    }))
                }))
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
        let easy = git.conflicts.iter().filter(|c| !c.resolved && self.outlooks.get(&c.path).is_some_and(|o| o.remembered || o.total > 0 && o.sure == o.total)).count();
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
            .when(easy > 0, |d| {
                d.child(button("settle", format!("Settle {easy} file{}", if easy == 1 { "" } else { "s" }), true, cx).tooltip(|_, cx| tooltip("Files where every conflict has only one answer, such as imports of both sides. You can look at each and undo it.".into(), cx)).on_click(act(|w, _, cx| w.resolve_known(cx))))
            })
            .child(button("continue", if more { "Resolve next" } else if stepping { "Continue" } else { "Finish merge" }, easy == 0, cx).when(left > 0 && !more, |d| d.opacity(0.5)).on_click(act(|w, window, cx| {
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
            .child(icon_button("stash-chosen", "stash", "Stash the ticked files", cx).on_click(cx.listener(|this, _, window, cx| {
                let _ = this.workspace.update(cx, |w, cx| w.stash_chosen(window, cx));
            })))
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
                    .child(icon_button("write-message", "agent", "Write the message with your agent", cx).on_click(cx.listener(|this, _, _, cx| {
                        let weak = this.workspace.clone();
                        cx.defer(move |cx| {
                            let _ = weak.update(cx, |w, cx| w.write_commit_message(cx));
                        });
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
        let project = self.project.read(cx);
        let (checking, checked) = (project.checking, project.checked);
        let header = panel_header("Problems", cx).when(project.index.is_some(), |d| {
            let note = if checking { "Checking…".to_string() } else { checked.map_or(String::new(), |n| format!("{} files checked", phoenix_core::usage::thousands(n))) };
            d.child(div().flex_1())
                .child(div().text_size(px(12.)).text_color(Theme::of(cx).faint).child(note))
                .child(icon_button("check-all", "check", "Check the syntax of every file", cx).on_click(cx.listener(|this, _, _, cx| this.project.update(cx, |p, cx| p.check_everything(cx).detach()))))
        });
        if rows.is_empty() {
            let text = match checked {
                Some(_) if !checking => "No syntax errors in this project.",
                _ => "No problems in the files that are open or changed. The button above checks all others too.",
            };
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
