//! Side-by-side comparison of two texts, with unchanged stretches folded away.
use crate::assets::CODE_FONT;
use crate::buffer::Buffer;
use crate::project::Project;
use crate::settings::Settings;
use crate::theme::Theme;
use crate::ui::{button, checkbox, icon_button, tooltip};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use phoenix_core::git::{self, Hunk};
use phoenix_core::syntax;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

enum Row {
    /// Old and new line numbers; None on the side where the line does not exist.
    Line(Option<u32>, Option<u32>, bool),
    Skipped(usize),
}

pub struct DiffView {
    pub title: String,
    pub path: PathBuf,
    old: Arc<str>,
    new: Arc<str>,
    old_lines: Vec<Range<usize>>,
    new_lines: Vec<Range<usize>>,
    old_colors: Vec<(Range<usize>, phoenix_core::pack::Style)>,
    new_colors: Vec<(Range<usize>, phoenix_core::pack::Style)>,
    rows: Vec<Row>,
    hunks: Vec<Hunk>,
    current: usize,
    list: UniformListScrollHandle,
    pub focus: FocusHandle,
    /// Set when the right side is the working file, which can then be reverted.
    live: Option<(Entity<Buffer>, WeakEntity<Project>)>,
    project: WeakEntity<Project>,
    /// Repository path when this compares with the last commit: changes can then be left out of the next one.
    pub committing: Option<String>,
    old_marks: Vec<Range<usize>>,
    new_marks: Vec<Range<usize>>,
    ignore_space: bool,
    _subscription: Option<Subscription>,
}

pub enum DiffEvent {
    Open(PathBuf, u32),
}
impl EventEmitter<DiffEvent> for DiffView {}

pub fn lines(text: &str) -> Vec<Range<usize>> {
    let mut start = 0;
    let mut lines = Vec::new();
    for line in text.split_inclusive('\n') {
        lines.push(start..start + line.trim_end_matches(['\n', '\r']).len());
        start += line.len();
    }
    lines
}

impl DiffView {
    pub fn new(title: String, path: PathBuf, old: String, new: String, live: Option<Entity<Buffer>>, project: &Entity<Project>, cx: &mut Context<Self>) -> Self {
        let subscription = live.as_ref().map(|buffer| {
            cx.observe(buffer, |this: &mut Self, buffer, cx| {
                let text = buffer.read(cx).text();
                if text != &*this.new {
                    this.new = text.into();
                    this.compute(None, cx);
                }
            })
        });
        let weak = project.downgrade();
        let mut view = Self {
            title,
            path,
            old: old.into(),
            new: new.into(),
            old_lines: Vec::new(),
            new_lines: Vec::new(),
            old_colors: Vec::new(),
            new_colors: Vec::new(),
            rows: Vec::new(),
            hunks: Vec::new(),
            current: 0,
            list: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            live: live.map(|b| (b, weak.clone())),
            project: weak,
            committing: None,
            old_marks: Vec::new(),
            new_marks: Vec::new(),
            ignore_space: false,
            _subscription: subscription,
        };
        let packs = project.read(cx).packs.clone();
        view.compute(Some(&packs), cx);
        view
    }

    /// Compares with the last commit, following it as new commits are made.
    pub fn follow_commits(&mut self, path: String, cx: &mut Context<Self>) {
        self.committing = Some(path);
        let Some(project) = self.project.upgrade() else { return };
        cx.subscribe(&project, |this: &mut Self, project, event, cx| {
            if !matches!(event, crate::project::ProjectEvent::Git) {
                return;
            }
            let (Some(repo), Some(path)) = (project.read(cx).repo.clone(), this.committing.clone()) else { return };
            cx.spawn(async move |this, cx| {
                let old = cx.background_executor().spawn(async move { repo.text_at("HEAD", &path) }).await.unwrap_or_default().replace("\r\n", "\n");
                let _ = this.update(cx, |this, cx| {
                    if *this.old != *old {
                        this.old = old.into();
                        this.compute(None, cx);
                    }
                    cx.notify();
                });
            })
            .detach();
        })
        .detach();
    }

    fn compute(&mut self, packs: Option<&phoenix_core::pack::Registry>, cx: &mut Context<Self>) {
        self.old_lines = lines(&self.old);
        self.new_lines = lines(&self.new);
        let pack = match packs {
            Some(packs) => packs.load_for_path(&self.path),
            None => self.project.upgrade().and_then(|p| p.read(cx).packs.load_for_path(&self.path)),
        };
        if let Some(pack) = pack {
            let colors = |text: &str| syntax::parse(&pack, text, None).map(|tree| syntax::highlight(&pack, &tree, text, 0..text.len())).unwrap_or_default();
            self.old_colors = colors(&self.old);
            self.new_colors = colors(&self.new);
        }
        self.hunks = if self.ignore_space { git::diff_words_only(&self.old, &self.new) } else { git::diff(&self.old, &self.new) };
        (self.old_marks, self.new_marks) = Default::default();
        for hunk in self.hunks.iter().filter(|h| !h.old.is_empty() && !h.new.is_empty()) {
            let span = |lines: &[Range<usize>], r: &Range<u32>| lines[r.start as usize].start..lines[r.end as usize - 1].end;
            let (a, b) = (span(&self.old_lines, &hunk.old), span(&self.new_lines, &hunk.new));
            let (left, right) = phoenix_core::merge::inline(&self.old[a.clone()], &self.new[b.clone()]);
            self.old_marks.extend(left.into_iter().map(|r| r.start + a.start..r.end + a.start));
            self.new_marks.extend(right.into_iter().map(|r| r.start + b.start..r.end + b.start));
        }
        self.rows.clear();
        const CONTEXT: u32 = 4;
        let (mut old, mut new) = (0u32, 0u32);
        let total = self.new_lines.len() as u32;
        for (i, hunk) in self.hunks.iter().enumerate() {
            let same = hunk.new.start - new;
            let lead = if i == 0 { 0 } else { CONTEXT };
            if same > lead + CONTEXT + 2 {
                for k in 0..lead {
                    self.rows.push(Row::Line(Some(old + k), Some(new + k), false));
                }
                self.rows.push(Row::Skipped((same - lead - CONTEXT) as usize));
                for k in same - CONTEXT..same {
                    self.rows.push(Row::Line(Some(old + k), Some(new + k), false));
                }
            } else {
                for k in 0..same {
                    self.rows.push(Row::Line(Some(old + k), Some(new + k), false));
                }
            }
            for k in 0..hunk.old.len().max(hunk.new.len()) as u32 {
                let pick = |range: &Range<u32>| (k < range.len() as u32).then(|| range.start + k);
                self.rows.push(Row::Line(pick(&hunk.old), pick(&hunk.new), true));
            }
            (old, new) = (hunk.old.end, hunk.new.end);
        }
        let rest = total.saturating_sub(new);
        let tail = if self.hunks.is_empty() { rest } else { rest.min(CONTEXT) };
        for k in 0..tail {
            self.rows.push(Row::Line(Some(old + k), Some(new + k), false));
        }
        if rest > tail {
            self.rows.push(Row::Skipped((rest - tail) as usize));
        }
        self.current = self.current.min(self.hunks.len().saturating_sub(1));
        cx.notify();
    }

    fn row_of_hunk(&self, index: usize) -> usize {
        let Some(hunk) = self.hunks.get(index) else { return 0 };
        self.rows
            .iter()
            .position(|r| matches!(r, Row::Line(old, new, true) if *old == Some(hunk.old.start) && !hunk.old.is_empty() || *new == Some(hunk.new.start) && !hunk.new.is_empty()))
            .unwrap_or(0)
    }

    fn jump(&mut self, delta: isize, cx: &mut Context<Self>) {
        if !self.hunks.is_empty() {
            self.current = (self.current as isize + delta).rem_euclid(self.hunks.len() as isize) as usize;
            self.list.scroll_to_item(self.row_of_hunk(self.current).saturating_sub(3), ScrollStrategy::Top);
            cx.notify();
        }
    }

    /// Whether a change goes into the next commit.
    fn included(&self, hunk: &Hunk, cx: &App) -> bool {
        let (Some(path), Some(project)) = (&self.committing, self.project.upgrade()) else { return true };
        !project.read(cx).left_out.get(path).is_some_and(|keys| keys.contains(&git::hunk_key(hunk, &self.old, &self.new)))
    }

    fn toggle_hunk(&mut self, index: usize, cx: &mut Context<Self>) {
        let (Some(path), Some(hunk), Some(project)) = (self.committing.clone(), self.hunks.get(index), self.project.upgrade()) else { return };
        let key = git::hunk_key(hunk, &self.old, &self.new);
        project.update(cx, |p, cx| {
            let keys = p.left_out.entry(path.clone()).or_default();
            if !keys.remove(&key) {
                keys.insert(key);
            }
            if keys.is_empty() {
                p.left_out.remove(&path);
            }
            cx.emit(crate::project::ProjectEvent::Git);
        });
        cx.notify();
    }

    /// Puts the current change back to its old text, in the working file.
    fn revert(&mut self, cx: &mut Context<Self>) {
        let (Some((buffer, _)), Some(hunk)) = (&self.live, self.hunks.get(self.current).cloned()) else { return };
        let old: String = {
            let from = self.old_lines.get(hunk.old.start as usize).map_or(self.old.len(), |r| r.start);
            let to = self.old_lines.get(hunk.old.end as usize).map_or(self.old.len(), |r| r.start);
            self.old[from..to].to_string()
        };
        let from = self.new_lines.get(hunk.new.start as usize).map_or(self.new.len(), |r| r.start);
        let to = self.new_lines.get(hunk.new.end as usize).map_or(self.new.len(), |r| r.start);
        buffer.update(cx, |b, cx| {
            b.edit(vec![(from..to, old)], &[], false, cx);
            if let Err(error) = b.save(cx) {
                log::error!("saving: {error:#}");
            }
        });
    }

    fn side(&self, line: Option<u32>, is_new: bool, changed: bool, theme: &Theme) -> Div {
        let (text, lines, colors, marks) = if is_new { (&self.new, &self.new_lines, &self.new_colors, &self.new_marks) } else { (&self.old, &self.old_lines, &self.old_colors, &self.old_marks) };
        let back = match (changed, line.is_some(), is_new) {
            (false, ..) => None,
            (true, true, true) => Some(theme.added_bg),
            (true, true, false) => Some(theme.removed_bg),
            (true, false, _) => Some(theme.hover),
        };
        let number = line.map(|l| (l + 1).to_string()).unwrap_or_default();
        let base = div().flex_1().min_w(px(0.)).h_full().flex().items_center().overflow_hidden().when_some(back, |d, b| d.bg(b));
        let base = base.child(div().w(px(48.)).flex_none().pr(px(10.)).text_right().text_color(theme.faint).child(number));
        let Some(range) = line.and_then(|l| lines.get(l as usize)).cloned() else { return base };
        let mark = if is_new { theme.added.opacity(0.28) } else { theme.error.opacity(0.2) };
        base.child(div().flex_none().whitespace_nowrap().child(code_line(text, range, colors, marks, mark, theme)))
    }
}

/// One line of code with its colours, and `marks` painted behind. All ranges are in bytes of `text`.
pub fn code_line(text: &str, range: Range<usize>, colors: &[(Range<usize>, phoenix_core::pack::Style)], marks: &[Range<usize>], mark: Hsla, theme: &Theme) -> StyledText {
    let source = &text[range.clone()];
    // Tabs become spaces; every position moves with them.
    let mut shown = String::with_capacity(source.len());
    let mut at = vec![0; source.len() + 1];
    for (i, c) in source.char_indices() {
        at[i] = shown.len();
        if c == '\t' { shown.push_str("    ") } else { shown.push(c) }
    }
    at[source.len()] = shown.len();
    let place = |r: &Range<usize>| at[r.start.max(range.start) - range.start]..at[r.end.min(range.end) - range.start];
    let first = colors.partition_point(|(r, _)| r.end <= range.start);
    let inks = colors[first..].iter().take_while(|(r, _)| r.start < range.end).map(|(r, style)| (place(r), HighlightStyle { color: Some(theme.code(*style)), ..Default::default() }));
    let first = marks.partition_point(|r| r.end <= range.start);
    let backs = marks[first..].iter().take_while(|r| r.start < range.end).map(|r| (place(r), HighlightStyle { background_color: Some(mark), ..Default::default() }));
    let runs: Vec<_> = combine_highlights(inks.filter(|(r, _)| r.start < r.end), backs.filter(|(r, _)| r.start < r.end)).collect();
    StyledText::new(shown).with_highlights(runs)
}

impl Focusable for DiffView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for DiffView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let settings = Settings::of(cx);
        let (size, height) = (settings.font_size, (settings.font_size * settings.line_height).round());
        let count = self.hunks.len();
        let summary = match count {
            0 => "No differences".to_string(),
            1 => "1 change".to_string(),
            n => format!("Change {} of {n}", self.current + 1),
        };
        let bar = div()
            .h(px(38.))
            .flex_none()
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(4.))
            .border_b_1()
            .border_color(theme.border)
            .child(icon_button("previous", "up", "Previous change (Shift+F7)", cx).on_click(cx.listener(|this, _, _, cx| this.jump(-1, cx))))
            .child(icon_button("next", "down", "Next change (F7)", cx).on_click(cx.listener(|this, _, _, cx| this.jump(1, cx))))
            .child(div().px(px(6.)).text_size(px(12.)).text_color(theme.muted).child(summary))
            .child(div().flex_1())
            .child(
                div()
                    .id("space")
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(12.))
                    .text_color(theme.muted)
                    .cursor_pointer()
                    .child(checkbox("space-box", self.ignore_space, cx))
                    .child("Ignore spaces")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.ignore_space = !this.ignore_space;
                        this.compute(None, cx);
                    })),
            )
            .when(self.live.is_some() && count > 0, |d| {
                d.child(button("revert", "Revert this change", false, cx).on_click(cx.listener(|this, _, _, cx| this.revert(cx))))
            })
            .child(button("open", "Open file", false, cx).on_click(cx.listener(|this, _, _, cx| {
                let line = this.hunks.get(this.current).map_or(0, |h| h.new.start);
                cx.emit(DiffEvent::Open(this.path.clone(), line));
            })));
        let list = uniform_list(
            "diff",
            self.rows.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let theme = Theme::of(cx).clone();
                range
                    .map(|i| {
                        let row = div().h(px(height)).w_full().flex();
                        match &this.rows[i] {
                            Row::Line(old, new, changed) => {
                                // The first row of a change carries its tick.
                                let hunk = this.hunks.iter().position(|h| *changed && if h.new.is_empty() { *old == Some(h.old.start) } else { *new == Some(h.new.start) });
                                let tick = hunk.filter(|_| this.committing.is_some()).map(|h| {
                                    let on = this.included(&this.hunks[h], cx);
                                    checkbox(("part", h), on, cx).tooltip(|_, cx| tooltip("Include this change in the commit".into(), cx)).on_click(cx.listener(move |this, _, _, cx| this.toggle_hunk(h, cx)))
                                });
                                row.child(this.side(*old, false, *changed, &theme))
                                    .child(div().w(px(if this.committing.is_some() { 24. } else { 1. })).h_full().flex_none().flex().items_center().justify_center().when(this.committing.is_none(), |d| d.bg(theme.border)).children(tick))
                                    .child(this.side(*new, true, *changed, &theme))
                            }
                            Row::Skipped(count) => row.items_center().justify_center().bg(theme.caret_row).text_color(theme.faint).child(format!("{count} unchanged lines")),
                        }
                        .into_any_element()
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.list)
        .flex_1()
        .font_family(CODE_FONT)
        .text_size(px(size));
        div().size_full().track_focus(&self.focus).key_context("Diff").flex().flex_col()
            .on_action(cx.listener(|this, _: &crate::merge_view::NextConflict, _, cx| this.jump(1, cx)))
            .on_action(cx.listener(|this, _: &crate::merge_view::PreviousConflict, _, cx| this.jump(-1, cx))).child(bar).child(list)
    }
}
