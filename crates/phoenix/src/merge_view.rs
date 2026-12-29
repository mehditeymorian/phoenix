//! Resolves one conflicted file: your side, the result, their side. The result is a real editor.
//!
//! It is a tab, not a dialog, so the rest of the project stays at hand while you decide. Half-finished
//! work is kept in the git folder and comes back when the file is opened again.
use crate::buffer::{Buffer, BufferEvent};
use crate::diff::code_line;
use crate::editor::{Editor, Mode};
use crate::project::Project;
use crate::settings::Settings;
use crate::theme::Theme;
use crate::ui::{button, icon, icon_button, small_icon, tooltip};
use crate::workspace::Workspace;
use crate::assets::CODE_FONT;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use phoenix_core::git::{Commit, Repo};
use phoenix_core::merge::{self, Side};
use phoenix_core::pack::Registry;
use phoenix_core::resolve::{self, Answer};
use phoenix_core::pack::Style;
use phoenix_core::syntax;
use serde::{Deserialize, Serialize};
use std::ops::Range;
use std::path::PathBuf;
use std::time::Duration;

actions!(merge, [NextConflict, PreviousConflict, TakeOurs, TakeTheirs, UseAnswer, FinishFile]);

const GUTTER: f32 = 50.;

struct Part {
    side: Side,
    base: String,
    /// Lines in our text and in theirs.
    lines: [Range<u32>; 2],
    /// Where the part sits in the result now.
    at: Range<usize>,
    /// The user said the middle is right although it still reads as before.
    kept: bool,
    /// What a rule, or the user's agent, says should stand here.
    answer: Option<Answer>,
    from_agent: bool,
}

struct Text {
    text: String,
    lines: Vec<Range<usize>>,
    colors: Vec<(Range<usize>, Style)>,
    /// Words that differ from the common ancestor.
    marks: Vec<Range<usize>>,
}

impl Text {
    fn slice(&self, lines: &Range<u32>) -> &str {
        let at = |line: u32| self.lines.get(line as usize).map_or(self.text.len(), |r| r.start);
        &self.text[at(lines.start)..at(lines.end)]
    }
}

#[derive(Serialize, Deserialize)]
struct Draft {
    sides: u64,
    result: String,
    parts: Vec<(Range<usize>, bool)>,
}

pub struct MergeView {
    pub path: String,
    repo: Repo,
    workspace: WeakEntity<Workspace>,
    names: [String; 2],
    history: [Vec<Commit>; 2],
    sides: [Text; 2],
    parts: Vec<Part>,
    pub editor: Entity<Editor>,
    /// Holds the keyboard after a click outside the editor, so shortcuts keep working.
    focus: FocusHandle,
    current: usize,
    fingerprint: u64,
    draft: Task<()>,
    busy: bool,
    /// Names the result declares twice, which the user was told about.
    doubled: Vec<String>,
    _subscriptions: Vec<Subscription>,
}

fn hash(texts: &[String; 3]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    texts.hash(&mut hasher);
    hasher.finish()
}

/// Where a range ends up after an edit of (start, removed, inserted) bytes.
fn follow(at: Range<usize>, (start, removed, inserted): (usize, usize, usize)) -> Range<usize> {
    let (s, e, end) = (at.start, at.end, start + removed);
    let shift = |x: usize| x - removed + inserted;
    // An empty range grows with text typed into it; text after a range is not part of it.
    if removed == 0 && start == s && s == e {
        return s..e + inserted;
    }
    if end <= s && !(removed == 0 && start == s) {
        return shift(s)..shift(e);
    }
    if start >= e {
        return at;
    }
    let from = if start >= s { s } else { start + inserted };
    let to = if end <= e { shift(e) } else { start + inserted };
    from..to.max(from)
}

impl MergeView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(path: String, repo: Repo, texts: [String; 3], answers: Vec<Option<Answer>>, names: [String; 2], history: [Vec<Commit>; 2], project: &Entity<Project>, workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let full: PathBuf = repo.root.join(&path);
        let packs = project.read(cx).packs.clone();
        let fingerprint = hash(&texts);
        let texts = texts.map(|t| t.replace("\r\n", "\n"));
        let [base, ours, theirs] = &texts;
        let side = |text: &String| {
            let colors = packs.load_for_path(&full).filter(|_| text.len() < 2 << 20);
            let colors = colors.and_then(|p| syntax::parse(&p, text, None).map(|tree| syntax::highlight(&p, &tree, text, 0..text.len()))).unwrap_or_default();
            Text { lines: crate::diff::lines(text), text: text.clone(), colors, marks: Vec::new() }
        };
        let mut sides = [side(ours), side(theirs)];
        let base_lines = merge::lines(base);
        let mut answers = answers.into_iter();
        let (mut result, mut parts, mut at) = (String::new(), Vec::new(), 0usize);
        for chunk in merge::chunks(base, ours, theirs) {
            result.extend(base_lines[at..chunk.base.start as usize].iter().copied());
            at = chunk.base.end as usize;
            let old = base_lines[chunk.base.start as usize..chunk.base.end as usize].concat();
            let lines = [chunk.ours.clone(), chunk.theirs.clone()];
            let texts = [sides[0].slice(&lines[0]).to_string(), sides[1].slice(&lines[1]).to_string()];
            for (i, changed) in [chunk.side != Side::Theirs, chunk.side != Side::Ours].into_iter().enumerate() {
                if changed && !old.is_empty() {
                    let from = sides[i].lines.get(lines[i].start as usize).map_or(0, |r| r.start);
                    let marks = merge::inline(&old, &texts[i]).1;
                    sides[i].marks.extend(marks.into_iter().map(|r| r.start + from..r.end + from));
                }
            }
            // Changes that do not collide are in the result from the start.
            let shown = match chunk.side {
                Side::Conflict => &old,
                Side::Theirs => &texts[1],
                _ => &texts[0],
            };
            let start = result.len();
            result.push_str(shown);
            let answer = if chunk.side == Side::Conflict { answers.next().flatten() } else { None };
            parts.push(Part { side: chunk.side, base: old, lines, at: start..result.len(), kept: false, answer, from_agent: false });
        }
        result.extend(base_lines[at..].iter().copied());
        let saved = std::fs::read_to_string(repo.merge_draft(&path)).ok().and_then(|t| serde_json::from_str::<Draft>(&t).ok());
        if let Some(saved) = saved.filter(|s| s.sides == fingerprint && s.parts.len() == parts.len()) {
            result = saved.result;
            for (part, (at, kept)) in parts.iter_mut().zip(saved.parts) {
                (part.at, part.kept) = (at.start.min(result.len())..at.end.min(result.len()), kept);
            }
        }
        let buffer = cx.new(|cx| Buffer::new(Some(full), result, Some(&packs), cx));
        let editor = cx.new(|cx| Editor::new(buffer.clone(), None, Mode::Code, window, cx));
        let subscriptions = vec![cx.subscribe(&buffer, Self::on_edit), cx.observe(&editor, |_, _, cx| cx.notify())];
        let mut view = Self { path, repo, workspace, names, history, sides, parts, editor, focus: cx.focus_handle(), current: 0, fingerprint, draft: Task::ready(()), busy: false, doubled: Vec::new(), _subscriptions: subscriptions };
        view.current = view.parts.iter().position(|p| p.side == Side::Conflict).unwrap_or(0);
        view.go_to(view.current, cx);
        view
    }

    fn on_edit(&mut self, _: Entity<Buffer>, event: &BufferEvent, cx: &mut Context<Self>) {
        let BufferEvent::Edited(changes) = event else { return };
        for change in changes {
            for part in &mut self.parts {
                part.at = follow(part.at.clone(), *change);
            }
        }
        self.save_draft(cx);
        cx.notify();
    }

    fn save_draft(&mut self, cx: &mut Context<Self>) {
        self.draft = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(300)).await;
            let _ = this.update(cx, |this, cx| {
                let draft = Draft { sides: this.fingerprint, result: this.editor.read(cx).text(cx), parts: this.parts.iter().map(|p| (p.at.clone(), p.kept)).collect() };
                let file = this.repo.merge_draft(&this.path);
                let _ = std::fs::create_dir_all(file.parent().unwrap());
                if let Err(error) = std::fs::write(file, serde_json::to_string(&draft).unwrap_or_default()) {
                    log::warn!("keeping the merge draft: {error}");
                }
            });
        });
    }

    fn text_of<'a>(&self, part: &Part, cx: &'a App) -> &'a str {
        let text = self.editor.read(cx).buffer.read(cx).text();
        text.get(part.at.clone()).unwrap_or_default()
    }

    /// Asked of the text itself, so undo and redo need no bookkeeping.
    fn is_open(&self, part: &Part, cx: &App) -> bool {
        part.side == Side::Conflict && !part.kept && self.text_of(part, cx) == part.base
    }

    fn left(&self, cx: &App) -> usize {
        self.parts.iter().filter(|p| self.is_open(p, cx)).count()
    }

    fn go_to(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(part) = self.parts.get(index) else { return };
        self.current = index;
        let position = self.editor.read(cx).buffer.read(cx).position(part.at.start);
        self.editor.update(cx, |e, cx| e.go_to(position, cx));
        cx.notify();
    }

    /// The next conflict that still needs a decision, or simply the next change when none does.
    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let count = self.parts.len();
        if count == 0 {
            return;
        }
        let any = self.left(cx) == 0;
        for n in 1..=count {
            let at = if forward { (self.current + n) % count } else { (self.current + count - n) % count };
            if any || self.is_open(&self.parts[at], cx) {
                return self.go_to(at, cx);
            }
        }
    }

    fn put(&mut self, index: usize, text: String, cx: &mut Context<Self>) {
        let Some(part) = self.parts.get_mut(index) else { return };
        self.current = index;
        part.kept = text == part.base;
        let range = part.at.clone();
        let buffer = self.editor.read(cx).buffer.clone();
        buffer.update(cx, |b, cx| b.edit(vec![(range, text)], &[], false, cx));
        self.save_draft(cx);
        cx.notify();
    }

    /// Takes one side. With the other side already taken, adds this one after it.
    fn take(&mut self, index: usize, side: usize, cx: &mut Context<Self>) {
        let Some(part) = self.parts.get(index) else { return };
        let (mine, other) = (self.sides[side].slice(&part.lines[side]).to_string(), self.sides[1 - side].slice(&part.lines[1 - side]));
        let now = self.text_of(part, cx);
        let both = part.side == Side::Conflict && now == other && !mine.is_empty() && !other.is_empty();
        let text = if both { format!("{now}{mine}") } else { mine };
        self.put(index, text, cx);
    }

    fn reset(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(part) = self.parts.get(index) else { return };
        let base = part.base.clone();
        self.put(index, base, cx);
        self.parts[index].kept = false;
    }

    /// Uses the answer of one conflict, or of all that have one.
    fn use_answers(&mut self, only: Option<usize>, cx: &mut Context<Self>) {
        let mut edits = Vec::new();
        for (i, part) in self.parts.iter().enumerate() {
            if only.is_none_or(|o| o == i) && self.is_open(part, cx) && let Some(answer) = &part.answer {
                edits.push((part.at.clone(), answer.text.clone()));
            }
        }
        let same: Vec<usize> = edits.iter().filter_map(|(at, text)| self.parts.iter().position(|p| p.at == *at && p.base == *text)).collect();
        let buffer = self.editor.read(cx).buffer.clone();
        buffer.update(cx, |b, cx| b.edit(edits, &[], false, cx));
        // An answer that leaves the lines as they were is a decision too.
        same.into_iter().for_each(|i| self.parts[i].kept = true);
        self.save_draft(cx);
        cx.notify();
    }

    /// Uses the suggestion of the current conflict and goes to the next open one.
    fn use_and_go(&mut self, cx: &mut Context<Self>) {
        self.use_answers(Some(self.current), cx);
        // The places of the conflicts follow the edit once this is over.
        let view = cx.entity();
        cx.defer(move |cx| view.update(cx, |this, cx| if this.left(cx) > 0 { this.step(true, cx) }));
    }

    /// The open conflicts, and how they read in a question to an agent.
    pub fn questions(&self, cx: &App) -> (Vec<usize>, String) {
        let text = self.editor.read(cx).buffer.read(cx).text().to_string();
        let asked: Vec<usize> = (0..self.parts.len()).filter(|i| self.is_open(&self.parts[*i], cx)).take(20).collect();
        let subjects = |side: usize| self.history[side].iter().map(|c| format!("- {}\n", c.subject)).collect::<String>();
        let mut out = format!("File: {}\nYours is {}, with these commits:\n{}Theirs is {}, with these commits:\n{}", self.path, self.names[0], subjects(0), self.names[1], subjects(1));
        for (n, i) in asked.iter().enumerate() {
            let part = &self.parts[*i];
            let near = |t: &str, last: bool| { let l: Vec<&str> = t.split_inclusive('\n').collect(); if last { l[l.len().saturating_sub(25)..].concat() } else { l[..l.len().min(25)].concat() } };
            let (before, after) = (near(&text[..part.at.start.min(text.len())], true), near(&text[part.at.end.min(text.len())..], false));
            out += &format!(
                "\nCONFLICT {}\nBefore it:\n```\n{before}```\nWhat both started from:\n```\n{}```\nYours:\n```\n{}```\nTheirs:\n```\n{}```\nAfter it:\n```\n{after}```\n",
                n + 1, part.base, self.sides[0].slice(&part.lines[0]), self.sides[1].slice(&part.lines[1])
            );
        }
        (asked, out)
    }

    /// Takes an answer of the agent as a suggestion, and says so when it would break the file.
    pub fn suggest(&mut self, index: usize, mut answer: Answer, packs: &Registry, cx: &mut Context<Self>) {
        let Some(part) = self.parts.get(index).filter(|p| self.is_open(p, cx)) else { return };
        let mut text = self.editor.read(cx).buffer.read(cx).text().to_string();
        let whole = |t: &str| resolve::sound(packs, self.path.as_ref(), t);
        if whole(&text) {
            text.replace_range(part.at.clone(), &answer.text);
            if !whole(&text) {
                answer.why += " Careful: with this the file has a syntax error.";
            }
        }
        (self.parts[index].answer, self.parts[index].from_agent) = (Some(answer), true);
        if !self.parts.get(self.current).is_some_and(|p| self.is_open(p, cx) && p.answer.is_some()) {
            self.go_to(index, cx);
        }
        cx.notify();
    }

    /// Writes the result, marks the file resolved, and moves on to the next one.
    fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.left(cx) > 0 {
            return self.step(true, cx);
        }
        let (repo, path, text) = (self.repo.clone(), self.path.clone(), self.editor.read(cx).text(cx));
        // What git cannot see: both sides added the same thing in different places.
        let packs = self.workspace.upgrade().map(|w| w.read(cx).project.read(cx).packs.clone());
        let doubled = packs.map(|p| resolve::twice(&p, path.as_ref(), &self.sides[0].text, &self.sides[1].text, &text)).unwrap_or_default();
        if !doubled.is_empty() && doubled != self.doubled {
            let note = format!("{} declared twice now, because both sides added it. Finish again if that is right.", if doubled.len() == 1 { format!("{} is", doubled[0]) } else { format!("{} are", doubled.join(", ")) });
            self.doubled = doubled;
            let _ = self.workspace.update(cx, |w, cx| w.show_toast(note, true, cx));
            return cx.notify();
        }
        self.busy = true;
        self.draft = Task::ready(());
        let work = cx.background_executor().spawn(async move {
            repo.resolve_with(&path, &text)?;
            let _ = std::fs::remove_file(repo.merge_draft(&path));
            anyhow::Ok(())
        });
        let path = self.path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                let _ = this.workspace.update(cx, |w, cx| match result {
                    Ok(()) => w.conflict_finished(&path, window, cx),
                    Err(error) => w.show_toast(format!("{error:#}"), true, cx),
                });
            });
        })
        .detach();
    }

    fn color(&self, part: &Part, theme: &Theme, cx: &App) -> Hsla {
        if part.side == Side::Conflict {
            return if self.is_open(part, cx) { theme.error } else { theme.faint };
        }
        let texts = if part.side == Side::Theirs { 1 } else { 0 };
        if part.base.is_empty() { theme.added } else if part.lines[texts].is_empty() { theme.removed } else { theme.changed }
    }

    /// Lines the part covers in the result.
    fn result_lines(&self, part: &Part, buffer: &Buffer) -> Range<u32> {
        let start = buffer.line_of(part.at.start.min(buffer.len()));
        let end = buffer.line_of(part.at.end.min(buffer.len()));
        let whole = part.at.end >= buffer.len() && !buffer.text().ends_with('\n') && part.at.end > part.at.start;
        start as u32..end as u32 + whole as u32
    }

    /// Scrolls a side so that whatever is a third down the middle sits beside its counterpart.
    fn side_scroll(&self, side: usize, scroll: f32, height: f32, line: f32, buffer: &Buffer) -> f32 {
        let anchor = height * 0.33;
        let at = (scroll + anchor) / line;
        // (middle start, middle end, side start, side end) of the last part above the anchor.
        let (mut middle, mut other) = (0f32, 0f32);
        for part in &self.parts {
            let m = self.result_lines(part, buffer);
            let s = &part.lines[side];
            if at < m.start as f32 {
                break;
            }
            if at < m.end as f32 {
                let share = (at - m.start as f32) / m.len().max(1) as f32;
                return (s.start as f32 + share * s.len() as f32) * line - anchor;
            }
            (middle, other) = (m.end as f32, s.end as f32);
        }
        (other + at - middle) * line - anchor
    }

    fn render_side(&self, side: usize, scroll: f32, line: f32, height: f32, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let text = &self.sides[side];
        let first = (scroll / line).floor().max(0.) as u32;
        let last = (((scroll + height) / line).ceil().max(0.) as u32 + 1).min(text.lines.len() as u32);
        let x = self.editor.read(cx).scroll.x;
        let mut bands = Vec::new();
        for (i, part) in self.parts.iter().enumerate() {
            let quiet = part.side == if side == 0 { Side::Theirs } else { Side::Ours };
            let range = &part.lines[side];
            if quiet || range.end < first || range.start > last {
                continue;
            }
            let color = self.color(part, theme, cx);
            let band = div().absolute().left_0().w_full().top(px(range.start as f32 * line - scroll)).when(i == self.current, |d| d.border_y_1().border_color(color.opacity(0.6)));
            bands.push(if range.is_empty() { band.h(px(2.)).bg(color.opacity(0.7)) } else { band.h(px(range.len() as f32 * line)).bg(color.opacity(0.13)) });
        }
        let rows = (first..last).map(|n| {
            let content = code_line(&text.text, text.lines[n as usize].clone(), &text.colors, &text.marks, theme.changed.opacity(0.22), theme);
            div()
                .absolute()
                .left_0()
                .w_full()
                .h(px(line))
                .top(px(n as f32 * line - scroll))
                .flex()
                .items_center()
                .child(div().w(px(42.)).h_full().flex_none().pr(px(10.)).text_right().text_color(theme.faint).child((n + 1).to_string()))
                .child(div().flex_1().min_w(px(0.)).overflow_hidden().child(div().ml(px(-x)).whitespace_nowrap().child(content)))
        });
        div()
            .id(("side", side))
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .relative()
            .overflow_hidden()
            .bg(theme.editor)
            .children(bands)
            .children(rows)
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                let Some(layout) = this.editor.read(cx).layout.clone() else { return };
                let at = ((f32::from(event.position().y - layout.bounds.top()) + scroll) / line).floor() as u32;
                if let Some(i) = this.parts.iter().position(|p| p.lines[side].contains(&at)) {
                    this.current = i;
                    cx.notify();
                }
            }))
            .into_any_element()
    }

    /// The strip between a side and the result: shapes that join the two, and the buttons.
    fn render_gutter(&self, side: usize, scroll: f32, line: f32, height: f32, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let middle_scroll = self.editor.read(cx).scroll.y;
        let mut shapes = Vec::new();
        let mut buttons = Vec::new();
        for (i, part) in self.parts.iter().enumerate() {
            let quiet = part.side == if side == 0 { Side::Theirs } else { Side::Ours };
            let middle = self.result_lines(part, self.editor.read(cx).buffer.read(cx));
            let place = |r: &Range<u32>, scroll: f32| (r.start as f32 * line - scroll, (r.end as f32 * line - scroll).max(r.start as f32 * line - scroll + 2.));
            let (s, m) = (place(&part.lines[side], scroll), place(&middle, middle_scroll));
            if quiet || (s.1 < 0. && m.1 < 0.) || (s.0 > height && m.0 > height) {
                continue;
            }
            let color = self.color(part, theme, cx);
            shapes.push((if side == 0 { (s, m) } else { (m, s) }, color.opacity(0.13)));
            let open = self.is_open(part, cx);
            let untouched = self.text_of(part, cx) == part.base && !open;
            let undo = !open && !(untouched && part.side != Side::Conflict) && (part.side != Side::Conflict || side == 0);
            let take = part.side == Side::Conflict || untouched;
            let small = |id: &'static str, glyph: &str, tip: &'static str, color: Hsla| {
                let hover = theme.hover;
                div()
                    .id((id, i * 2 + side))
                    .size(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .tooltip(move |_, cx| tooltip(tip.into(), cx))
                    .child(icon(glyph, color).size(px(14.)))
            };
            let strong = if open { theme.text } else { theme.muted };
            let mut row = Vec::new();
            if take {
                let (glyph, tip) = if side == 0 { ("take-right", "Take yours. With theirs already taken, adds yours after it.") } else { ("take-left", "Take theirs. With yours already taken, adds theirs after it.") };
                row.push(small("take", glyph, tip, strong).on_click(cx.listener(move |this, _, _, cx| this.take(i, side, cx))));
            }
            if undo {
                row.push(small("reset", "rollback", "Undo this decision", theme.muted).on_click(cx.listener(move |this, _, _, cx| this.reset(i, cx))));
            }
            if open && side == 0 && part.answer.is_some() {
                row.push(small("answer", if part.from_agent { "agent" } else { "wand" }, "Use the suggestion for this conflict", theme.accent).on_click(cx.listener(move |this, _, _, cx| {
                    this.current = i;
                    this.use_answers(Some(i), cx)
                })));
            }
            // Beside the text it takes, but never scrolled away while part of the change is in view.
            let top = s.0.max(0.).min((s.1 - 20.).max(s.0)) + (line - 20.) / 2.;
            buttons.push(div().absolute().top(px(top)).when(side == 0, |d| d.left(px(3.))).when(side == 1, |d| d.right(px(3.)).flex_row_reverse()).flex().gap(px(1.)).children(row));
        }
        let back = theme.editor;
        let drawing = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                window.paint_quad(fill(bounds, back));
                let (left, right) = (bounds.left(), bounds.right());
                let bend = (right - left) * 0.5;
                for ((a, b), color) in shapes {
                    let y = |v: f32| bounds.top() + px(v);
                    let mut path = PathBuilder::fill();
                    path.move_to(point(left, y(a.0)));
                    path.cubic_bezier_to(point(right, y(b.0)), point(left + bend, y(a.0)), point(right - bend, y(b.0)));
                    path.line_to(point(right, y(b.1)));
                    path.cubic_bezier_to(point(left, y(a.1)), point(right - bend, y(b.1)), point(left + bend, y(a.1)));
                    path.close();
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color);
                    }
                }
            },
        )
        .absolute()
        .size_full();
        div().w(px(GUTTER)).flex_none().h_full().relative().overflow_hidden().child(drawing).children(buttons).into_any_element()
    }
}

impl Focusable for MergeView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.read(cx).focus.clone()
    }
}

impl Render for MergeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let settings = Settings::of(cx);
        let (size, line) = (settings.font_size, (settings.font_size * settings.line_height).round());
        let bands = {
            let buffer = self.editor.read(cx).buffer.read(cx);
            self.parts.iter().enumerate().map(|(i, p)| (self.result_lines(p, buffer), self.color(p, &theme, cx), i == self.current)).collect()
        };
        self.editor.update(cx, |e, _| e.bands = bands);
        let height = self.editor.read(cx).layout.as_ref().map_or(f32::from(window.viewport_size().height), |l| f32::from(l.bounds.size.height));
        let scroll = self.editor.read(cx).scroll.y;
        let scrolls = [0, 1].map(|side| self.side_scroll(side, scroll, height, line, self.editor.read(cx).buffer.read(cx)));

        let left = self.left(cx);
        let total = self.parts.iter().filter(|p| p.side == Side::Conflict).count();
        let answered = self.parts.iter().filter(|p| p.answer.is_some() && self.is_open(p, cx)).count();
        let agent = self.workspace.upgrade().is_some_and(|w| w.read(cx).has_agent(cx));
        let status = match (left, total) {
            (0, 0) => "No conflicts, every change is in".to_string(),
            (0, _) => "Every conflict is decided".to_string(),
            (n, total) => format!("{n} of {total} conflict{} left", if total == 1 { "" } else { "s" }),
        };
        let current_open = self.parts.get(self.current).is_some_and(|p| self.is_open(p, cx));
        let bar = div()
            .h(px(38.))
            .flex_none()
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(4.))
            .overflow_hidden()
            .border_b_1()
            .border_color(theme.border)
            .child(icon_button("previous", "up", "Previous conflict (Shift+F7)", cx).on_click(cx.listener(|this, _, _, cx| this.step(false, cx))))
            .child(icon_button("next", "down", "Next conflict (F7)", cx).on_click(cx.listener(|this, _, _, cx| this.step(true, cx))))
            .child(div().px(px(6.)).whitespace_nowrap().text_size(px(12.)).text_color(if left > 0 { theme.error } else { theme.muted }).child(status))
            .child(div().flex_1())
            .when(current_open, |d| {
                d.child(button("keep", "Leave middle as it is", false, cx).on_click(cx.listener(|this, _, _, cx| {
                    let at = this.current;
                    this.parts[at].kept = true;
                    this.save_draft(cx);
                    this.step(true, cx);
                })))
            })
            .when(left > answered && agent, |d| {
                d.child(button("ask", "Ask agent", false, cx).tooltip(|_, cx| tooltip("Asks your agent what should stand at the open conflicts. It only suggests.".into(), cx)).on_click(cx.listener(|this, _, _, cx| {
                    let (workspace, view) = (this.workspace.clone(), cx.entity());
                    cx.defer(move |cx| { let _ = workspace.update(cx, |w, cx| w.ask_about_conflicts(view, cx)); });
                })))
            })
            .when(answered > 1, |d| {
                d.child(button("answers", format!("Use {answered} suggestions"), false, cx).on_click(cx.listener(|this, _, _, cx| this.use_answers(None, cx))))
            })
            .child(button("finish", if left > 0 { "Next conflict" } else { "Finish file" }, true, cx).on_click(cx.listener(|this, _, window, cx| this.finish(window, cx))));
        let hint = self.parts.get(self.current).filter(|p| self.is_open(p, cx)).and_then(|p| Some((p.answer.clone()?, p.from_agent))).map(|(answer, from_agent)| {
            let lines: Vec<&str> = answer.text.lines().collect();
            let more = lines.len().saturating_sub(7);
            let code = lines.iter().take(7).map(|l| div().min_h(px(17.)).whitespace_nowrap().child(l.replace('\t', "    "))).collect::<Vec<_>>();
            div()
                .flex_none()
                .px(px(14.))
                .py(px(9.))
                .flex()
                .items_start()
                .gap(px(10.))
                .border_b_1()
                .border_color(theme.border)
                .bg(theme.accent.opacity(0.06))
                .text_size(px(13.))
                .child(div().pt(px(2.)).child(small_icon(if from_agent { "agent" } else { "wand" }, theme.accent)))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(answer.why.clone())
                        .child(div().mt(px(6.)).overflow_hidden().font_family(CODE_FONT).text_size(px(12.)).line_height(px(17.)).text_color(theme.muted).children(code).when(more > 0, |d| d.child(div().text_color(theme.faint).child(format!("{more} more lines")))).when(lines.is_empty(), |d| d.child("Nothing stays here"))),
                )
                .child(button("use", "Use it", false, cx).on_click(cx.listener(|this, _, _, cx| {
                    this.use_and_go(cx);
                })))
        });
        let heading = |side: usize| {
            let (name, commits) = (self.names[side].clone(), self.history[side].clone());
            let lead = if side == 0 { "Yours" } else { "Theirs" };
            let latest = commits.first().map(|c| c.subject.clone()).unwrap_or_default();
            let tip = commits.iter().map(|c| format!("{}  {}, {}", c.subject, c.author, c.when)).collect::<Vec<_>>().join("\n");
            div()
                .id(("heading", side))
                .flex_1()
                .min_w(px(0.))
                .px(px(12.))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().flex_none().text_color(theme.muted).child(lead))
                .child(div().flex_none().max_w(relative(0.5)).truncate().font_weight(FontWeight::MEDIUM).child(name))
                .child(div().flex_1().min_w(px(0.)).truncate().text_color(theme.faint).child(latest))
                .when(!tip.is_empty(), |d| d.tooltip(move |_, cx| tooltip(tip.clone().into(), cx)))
        };
        let headings = div()
            .h(px(28.))
            .flex_none()
            .flex()
            .items_center()
            .text_size(px(12.))
            .border_b_1()
            .border_color(theme.border)
            .child(heading(0))
            .child(div().w(px(GUTTER)).flex_none())
            .child(div().flex_1().min_w(px(0.)).px(px(12.)).flex().gap(px(8.)).child(div().text_color(theme.muted).child("Result")).child(div().min_w(px(0.)).truncate().text_color(theme.faint).child(self.path.clone())))
            .child(div().w(px(GUTTER)).flex_none())
            .child(heading(1));
        let body = div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .font_family(CODE_FONT)
            .text_size(px(size))
            .line_height(px(line))
            .child(self.render_side(0, scrolls[0], line, height, &theme, cx))
            .child(self.render_gutter(0, scrolls[0], line, height, &theme, cx))
            .child(div().flex_1().min_w(px(0.)).h_full().child(self.editor.clone()))
            .child(self.render_gutter(1, scrolls[1], line, height, &theme, cx))
            .child(self.render_side(1, scrolls[1], line, height, &theme, cx))
            .on_scroll(cx.listener(move |this, event: &ScrollEvent, window, cx| {
                // The editor scrolls itself; anywhere else moves the three together.
                let inside = this.editor.read(cx).layout.as_ref().is_some_and(|l| l.bounds.contains(&event.position));
                if !inside {
                    let delta = event.delta.pixel_delta(px(line), window.viewport_size());
                    this.editor.update(cx, |e, cx| {
                        e.scroll.y -= f32::from(delta.y);
                        e.scroll.x = (e.scroll.x - f32::from(delta.x)).max(0.);
                        cx.notify();
                    });
                }
            }));
        div()
            .size_full()
            .key_context("Merge")
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .on_action(cx.listener(|this, _: &NextConflict, _, cx| this.step(true, cx)))
            .on_action(cx.listener(|this, _: &PreviousConflict, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &TakeOurs, _, cx| this.take(this.current, 0, cx)))
            .on_action(cx.listener(|this, _: &TakeTheirs, _, cx| this.take(this.current, 1, cx)))
            .on_action(cx.listener(|this, _: &UseAnswer, _, cx| {
                this.use_and_go(cx);
            }))
            .on_action(cx.listener(|this, _: &FinishFile, window, cx| this.finish(window, cx)))
            .child(bar)
            .children(hint)
            .child(headings)
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::follow;

    #[core::prelude::v1::test]
    fn parts_follow_edits() {
        assert_eq!(follow(5..9, (0, 0, 3)), 8..12);
        assert_eq!(follow(5..9, (5, 4, 10)), 5..15);
        assert_eq!(follow(5..9, (9, 0, 4)), 5..9);
        assert_eq!(follow(5..5, (5, 0, 4)), 5..9);
        assert_eq!(follow(5..9, (5, 4, 0)), 5..5);
        assert_eq!(follow(5..9, (6, 1, 0)), 5..8);
        assert_eq!(follow(5..9, (2, 3, 0)), 2..6);
        assert_eq!(follow(5..9, (3, 4, 1)), 4..6);
        assert_eq!(follow(5..9, (7, 6, 1)), 5..8);
    }
}
