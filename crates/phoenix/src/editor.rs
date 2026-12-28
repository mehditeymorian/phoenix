//! The code editor, also used for every text field. Editing commands live here; `editor_view` draws it.
use crate::buffer::{Buffer, BufferEvent, Selection};
use crate::project::Project;
use crate::settings::Settings;
use crate::ui::ask;
use gpui::*;
use phoenix_core::git::BlameLine;
use phoenix_core::lsp::{Completion, Position, TextEdit};
use phoenix_core::syntax;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;
use unicode_segmentation::GraphemeCursor;

actions!(
    editor,
    [
        Left, Right, Up, Down, SelectLeft, SelectRight, SelectUp, SelectDown, WordLeft, WordRight, SelectWordLeft, SelectWordRight, LineStart,
        LineEnd, SelectLineStart, SelectLineEnd, DocStart, DocEnd, SelectDocStart, SelectDocEnd, PageUp, PageDown, SelectAll, Backspace, Delete,
        DeleteWordLeft, DeleteWordRight, DeleteToLineStart, DeleteLine, Newline, NewlineBelow, NewlineAbove, Tab, Outdent, Undo, Redo, Copy, Cut,
        Paste, Duplicate, MoveLineUp, MoveLineDown, JoinLines, SortLines, ToggleComment, ExtendSelection, ShrinkSelection, SelectNextOccurrence,
        SelectAllOccurrences, AddCaretAbove, AddCaretBelow, Escape, Complete, QuickDoc, ParameterInfo, NextProblem, PreviousProblem, NextChange,
        PreviousChange, ToggleFold, FoldAll, UnfoldAll, MatchingBrace, ToggleCase
    ]
);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    Code,
    /// A one-line field.
    Line,
    /// A small multi-line box without a gutter.
    Text,
}

pub enum EditorEvent {
    /// Enter in a one-line field.
    Confirm,
    Cancelled,
    Changed,
    Moved,
    /// Clicks in the gutter and on code that the workspace answers.
    ToggleBreakpoint(u32),
    BreakpointMenu(u32, Point<Pixels>),
    RunMenu(u32, Point<Pixels>),
    GoToDefinition,
    ShowChange,
    /// A click on a run mark a plugin made: plugin, command, line.
    PluginRun(String, String, u32),
    Say(String),
    /// A path typed by the user, relative to the project.
    Open(String),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Reveal {
    Fit,
    Center,
}

pub struct CompletionMenu {
    all: Vec<Completion>,
    pub shown: Vec<(usize, Vec<usize>)>,
    pub selected: usize,
    /// Where the word being completed starts.
    pub start: usize,
    pub scroll: UniformListScrollHandle,
    /// Names of a plugin, which may hold signs such as - and $.
    plain: bool,
    /// The user moved through it, so Tab is about the list and not about the grey text.
    touched: bool,
    /// A language server is still thinking; its answer joins these.
    early: bool,
}

impl CompletionMenu {
    pub fn item(&self, row: usize) -> &Completion {
        &self.all[self.shown[row].0]
    }
}

pub enum Card {
    Doc { at: usize, text: String },
    Signature { at: usize, label: String, active: String },
}

#[derive(Clone, Copy)]
enum Drag {
    Caret,
    Word(usize, usize),
    Line(usize),
}

pub struct Editor {
    pub buffer: Entity<Buffer>,
    pub project: Option<WeakEntity<Project>>,
    pub focus: FocusHandle,
    pub mode: Mode,
    pub placeholder: SharedString,
    /// Answers completion instead of a language server: (text, caret) to choices.
    pub completer: Option<Rc<dyn Fn(&str, usize, &App) -> Vec<Completion>>>,
    pub selections: Vec<Selection>,
    /// Pixels.
    pub scroll: Point<f32>,
    pub reveal: Option<Reveal>,
    pub layout: Option<Rc<crate::editor_view::Layout>>,
    drag: Option<Drag>,
    goal: Option<f32>,
    pub completion: Option<CompletionMenu>,
    pub card: Option<Card>,
    pub marked: Option<Range<usize>>,
    /// Grey text at an offset: how the line could go on. Tab takes it.
    pub ghost: Option<(usize, String)>,
    guessing: Task<()>,
    /// Code like this file's, to guess from. Read once, at the first keystroke.
    corpus: Option<std::sync::Arc<Vec<String>>>,
    pub folded: Vec<(u32, u32)>,
    pub matches: Vec<Range<usize>>,
    pub occurrences: Vec<Range<usize>>,
    pub blame: Option<Vec<BlameLine>>,
    pub paused_line: Option<u32>,
    /// Coloured stretches of lines, set by views that build on the editor: (lines, colour, current).
    pub bands: Vec<(Range<u32>, Hsla, bool)>,
    /// Words after the end of a line: values while debugging, costs from a profile.
    pub notes: std::collections::BTreeMap<u32, Vec<(String, Hsla)>>,
    /// How often each line ran, from the last coverage run.
    pub coverage: std::collections::BTreeMap<u32, u64>,
    /// Who changed a line, shown faintly after it: (line, words).
    pub whisper: Option<(u32, String)>,
    pub hover_line: Option<u32>,
    pub blink_on: bool,
    focused: bool,
    grown: Vec<Vec<Selection>>,
    stops: Vec<Range<usize>>,
    own_edits: usize,
    request: Task<()>,
    card_request: Task<()>,
    blink: Task<()>,
    hints: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<EditorEvent> for Editor {}

impl Focusable for Editor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// How often each completion was chosen since the app started.
#[derive(Default)]
struct Learned(std::collections::HashMap<String, i32>);
impl Global for Learned {}

/// Half a megabyte around an offset, for files too large to go through on every key.
fn nearby(text: &str, at: usize) -> Range<usize> {
    let floor = |i: usize| phoenix_core::lsp::floor_boundary(text, i);
    floor(at.saturating_sub(1 << 18))..floor((at + (1 << 18)).min(text.len()))
}

const OPEN: [(char, char); 6] = [('(', ')'), ('[', ']'), ('{', '}'), ('"', '"'), ('\'', '\''), ('`', '`')];

impl Editor {
    pub fn new(buffer: Entity<Buffer>, project: Option<WeakEntity<Project>>, mode: Mode, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle().tab_stop(mode != Mode::Code);
        let subscriptions = vec![
            cx.subscribe(&buffer, Self::on_buffer_event),
            cx.on_focus(&focus, window, |this, _, cx| {
                this.focused = true;
                this.restart_blink(cx)
            }),
            cx.on_blur(&focus, window, |this, _, cx| {
                this.focused = false;
                this.completion = None;
                this.ghost = None;
                this.card = None;
                this.blink_on = false;
                this.blink = Task::ready(());
                cx.notify();
            }),
        ];
        Self {
            buffer,
            project,
            focus,
            mode,
            placeholder: "".into(),
            completer: None,
            selections: vec![Selection::caret(0)],
            scroll: point(0., 0.),
            reveal: None,
            layout: None,
            drag: None,
            goal: None,
            completion: None,
            card: None,
            marked: None,
            ghost: None,
            guessing: Task::ready(()),
            corpus: None,
            folded: Vec::new(),
            matches: Vec::new(),
            occurrences: Vec::new(),
            blame: None,
            paused_line: None,
            bands: Vec::new(),
            notes: Default::default(),
            coverage: Default::default(),
            whisper: None,
            hover_line: None,
            blink_on: true,
            focused: false,
            grown: Vec::new(),
            stops: Vec::new(),
            own_edits: 0,
            request: Task::ready(()),
            card_request: Task::ready(()),
            blink: Task::ready(()),
            hints: Task::ready(()),
            _subscriptions: subscriptions,
        }
    }

    pub fn field(placeholder: impl Into<SharedString>, window: &mut Window, cx: &mut App) -> Entity<Self> {
        Self::simple(Mode::Line, placeholder, window, cx)
    }

    pub fn simple(mode: Mode, placeholder: impl Into<SharedString>, window: &mut Window, cx: &mut App) -> Entity<Self> {
        let buffer = cx.new(|cx| Buffer::plain("", cx));
        let placeholder = placeholder.into();
        cx.new(|cx| {
            let mut editor = Self::new(buffer, None, mode, window, cx);
            editor.placeholder = placeholder;
            editor
        })
    }

    pub fn text(&self, cx: &App) -> String {
        self.buffer.read(cx).text().to_string()
    }

    pub fn set_value(&mut self, text: &str, cx: &mut Context<Self>) {
        let len = self.buffer.read(cx).len();
        self.replace(vec![(0..len, text.to_string())], false, cx);
        self.selections = vec![Selection { anchor: 0, head: text.len() }];
        self.scroll = point(0., 0.);
        cx.notify();
    }

    fn on_buffer_event(&mut self, _: Entity<Buffer>, event: &BufferEvent, cx: &mut Context<Self>) {
        match event {
            BufferEvent::Edited(changes) => {
                if self.own_edits > 0 {
                    self.own_edits -= 1;
                } else {
                    // Another view edited this file: keep carets on their text.
                    let map = |at: usize| map_offset(at, changes);
                    for s in &mut self.selections {
                        *s = Selection { anchor: map(s.anchor), head: map(s.head) };
                    }
                    self.completion = None;
                    self.occurrences.clear();
                }
                let limit = self.buffer.read(cx).line_count() as u32;
                self.folded.retain(|f| f.1 < limit);
                self.matches.clear();
                self.blame = None;
                self.whisper = None;
                self.notes.clear();
                self.coverage.clear();
                cx.emit(EditorEvent::Changed);
                self.refresh_hints(cx);
            }
            BufferEvent::Refreshed => {
                // A fold that no longer matches the code opens.
                let folds = &self.buffer.read(cx).folds;
                self.folded.retain(|f| folds.contains(f));
            }
            BufferEvent::Saved | BufferEvent::Checked => {}
        }
        cx.notify();
    }

    fn restart_blink(&mut self, cx: &mut Context<Self>) {
        self.blink_on = true;
        // After a few seconds without input the caret stays lit and the window stops drawing.
        self.blink = cx.spawn(async move |this, cx| {
            for step in 0..20 {
                cx.background_executor().timer(Duration::from_millis(530)).await;
                let alive = this.update(cx, |this, cx| {
                    this.blink_on = step % 2 == 1;
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        cx.notify();
    }

    // ---------------------------------------------------------------- selections

    pub fn head(&self) -> usize {
        self.selections.last().map_or(0, |s| s.head)
    }

    pub fn position(&self, cx: &App) -> Position {
        self.buffer.read(cx).position(self.head())
    }

    pub fn selected_text(&self, cx: &App) -> String {
        let buffer = self.buffer.read(cx);
        self.selections.last().map(|s| buffer.text()[s.range()].to_string()).unwrap_or_default()
    }

    pub fn select(&mut self, mut selections: Vec<Selection>, reveal: Reveal, cx: &mut Context<Self>) {
        let len = self.buffer.read(cx).len();
        for s in &mut selections {
            s.anchor = s.anchor.min(len);
            s.head = s.head.min(len);
        }
        let primary = *selections.last().unwrap_or(&Selection::caret(0));
        selections.sort_by_key(|s| (s.range().start, s.range().end));
        let mut merged: Vec<Selection> = Vec::with_capacity(selections.len());
        for s in selections {
            match merged.last_mut() {
                Some(last) if s.range().start < last.range().end || (s.range().start == last.range().end && (s.is_empty() || last.is_empty())) => {
                    let range = last.range().start..last.range().end.max(s.range().end);
                    *last = if last.head < last.anchor { Selection { anchor: range.end, head: range.start } } else { Selection { anchor: range.start, head: range.end } };
                }
                _ => merged.push(s),
            }
        }
        // The most recent caret stays primary.
        if let Some(at) = merged.iter().position(|s| s.range().start <= primary.head && primary.head <= s.range().end) {
            let s = merged.remove(at);
            merged.push(s);
        }
        self.selections = merged;
        if self.ghost.as_ref().is_some_and(|g| g.0 != self.head()) {
            self.ghost = None;
        }
        self.reveal = Some(reveal);
        self.card = None;
        self.unfold_carets(cx);
        self.update_occurrences(cx);
        if self.focused {
            self.restart_blink(cx);
        }
        cx.emit(EditorEvent::Moved);
        cx.notify();
    }

    pub fn go_to(&mut self, position: Position, cx: &mut Context<Self>) {
        let offset = self.buffer.read(cx).offset(position);
        self.goal = None;
        self.select(vec![Selection::caret(offset)], Reveal::Center, cx);
    }

    fn unfold_carets(&mut self, cx: &App) {
        let buffer = self.buffer.read(cx);
        let lines: Vec<u32> = self.selections.iter().map(|s| buffer.line_of(s.head) as u32).collect();
        self.folded.retain(|f| !lines.iter().any(|l| f.0 < *l && *l <= f.1));
    }

    /// Marks other copies of the word under the caret, or of a short selection.
    fn update_occurrences(&mut self, cx: &App) {
        self.occurrences.clear();
        if self.mode != Mode::Code || self.selections.len() != 1 {
            return;
        }
        let buffer = self.buffer.read(cx);
        let selection = self.selections[0];
        let range = if selection.is_empty() { buffer.word_at(selection.head) } else { selection.range() };
        let word = &buffer.text()[range.clone()];
        if word.len() < 2 || word.len() > 100 || word.contains('\n') || !word.chars().all(|c| c.is_alphanumeric() || c == '_') || buffer.len() > 1 << 20 {
            return;
        }
        let is_word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        let text = buffer.text();
        self.occurrences = text
            .match_indices(word)
            .filter(|(i, m)| !is_word(text[..*i].chars().next_back()) && !is_word(text[i + m.len()..].chars().next()))
            .map(|(i, m)| i..i + m.len())
            .take(2000)
            .collect();
        if self.occurrences.len() < 2 {
            self.occurrences.clear();
        }
    }

    fn move_carets(&mut self, extend: bool, cx: &mut Context<Self>, step: impl Fn(&Buffer, Selection) -> usize) {
        let buffer = self.buffer.read(cx);
        let moved = self
            .selections
            .iter()
            .map(|s| {
                let head = step(buffer, *s);
                Selection { anchor: if extend { s.anchor } else { head }, head }
            })
            .collect();
        self.goal = None;
        self.grown.clear();
        self.completion = None;
        self.select(moved, Reveal::Fit, cx);
    }

    fn move_vertically(&mut self, rows: i64, extend: bool, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.clone() else { return };
        let buffer = self.buffer.read(cx);
        let goal = self.goal;
        let mut kept = None;
        let last_row = self.row_of(buffer.line_count() as u32 - 1) as i64;
        let moved = self
            .selections
            .iter()
            .map(|s| {
                let from = buffer.line_of(s.head);
                let column = goal.unwrap_or_else(|| {
                    let line = buffer.line(from);
                    visual_column(line, s.head - buffer.line_range(from).start, layout.tab)
                });
                kept = Some(column);
                let row = self.row_of(from as u32) as i64 + rows;
                let head = if row < 0 {
                    0
                } else if row > last_row {
                    buffer.len()
                } else {
                    let line = self.line_at(row as usize) as usize;
                    buffer.line_range(line).start + column_to_byte(buffer.line(line), column, layout.tab)
                };
                Selection { anchor: if extend { s.anchor } else { head }, head }
            })
            .collect();
        self.completion = None;
        self.grown.clear();
        self.select(moved, Reveal::Fit, cx);
        self.goal = kept;
    }

    // Rows are lines minus folded ones.
    pub fn row_of(&self, line: u32) -> usize {
        let hidden: u32 = self.folded.iter().map(|&(start, end)| if line > end { end - start } else if line > start { line - start } else { 0 }).sum();
        (line - hidden) as usize
    }

    pub fn line_at(&self, row: usize) -> u32 {
        let mut line = row as u32;
        for &(start, end) in &self.folded {
            if line > start {
                line += end - start;
            }
        }
        line
    }

    // ---------------------------------------------------------------- editing

    /// Applies edits and puts a caret at the end of each.
    pub fn replace(&mut self, edits: Vec<(Range<usize>, String)>, typing: bool, cx: &mut Context<Self>) -> Vec<Range<usize>> {
        let before = self.selections.clone();
        let results = self.buffer.update(cx, |b, cx| b.edit(edits, &before, typing, cx));
        if !results.is_empty() {
            self.own_edits += 1;
            self.grown.clear();
            self.goal = None;
        }
        results
    }

    fn edit_selections(&mut self, typing: bool, cx: &mut Context<Self>, make: impl Fn(&Buffer, Range<usize>) -> (Range<usize>, String)) {
        let buffer = self.buffer.read(cx);
        let mut edits: Vec<(Range<usize>, String)> = self.selections.iter().map(|s| make(buffer, s.range())).collect();
        edits.sort_by_key(|e| e.0.start);
        for i in 1..edits.len() {
            let floor = edits[i - 1].0.end;
            edits[i].0.start = edits[i].0.start.max(floor);
            edits[i].0.end = edits[i].0.end.max(edits[i].0.start);
        }
        let stops = std::mem::take(&mut self.stops);
        let summary: Vec<(usize, usize, usize)> = edits.iter().rev().map(|(r, t)| (r.start, r.len(), t.len())).collect();
        let results = self.replace(edits, typing, cx);
        if results.is_empty() {
            return;
        }
        // Snippet fields grow with what is typed into them.
        self.stops = stops
            .into_iter()
            .map(|stop| {
                summary.iter().fold(stop, |stop, &(at, removed, inserted)| {
                    let end = if at <= stop.end { (stop.end + inserted).saturating_sub(removed) } else { stop.end };
                    let start = if at < stop.start { (stop.start + inserted).saturating_sub(removed) } else { stop.start };
                    start..end.max(start)
                })
            })
            .collect();
        let carets = results.iter().map(|r| Selection::caret(r.end)).collect();
        self.select(carets, Reveal::Fit, cx);
        let selections = self.selections.clone();
        self.buffer.update(cx, |b, _| b.set_after(&selections));
    }

    /// Typed or composed text.
    pub fn type_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = if self.mode == Mode::Line { text.replace('\n', " ") } else { text.to_string() };
        let typed = text.chars().next().filter(|_| text.chars().count() == 1);
        if self.mode == Mode::Code && let Some(c) = typed {
            let buffer = self.buffer.read(cx);
            let next = |s: &Selection| buffer.text()[s.range().end..].chars().next();
            let previous = |s: &Selection| buffer.text()[..s.range().start].chars().next_back();
            // Typing a closer that is already there steps over it.
            if OPEN.iter().any(|(_, close)| *close == c) && self.selections.iter().all(|s| s.is_empty() && next(s) == Some(c)) {
                return self.move_carets(false, cx, move |_, s| s.head + c.len_utf8());
            }
            if let Some((open, close)) = OPEN.iter().find(|(open, _)| *open == c).copied() {
                if self.selections.iter().all(|s| !s.is_empty()) {
                    let wrapped: Vec<(Range<usize>, String)> =
                        self.selections.iter().map(|s| (s.range(), format!("{open}{}{close}", &buffer.text()[s.range()]))).collect();
                    let results = self.replace(wrapped, false, cx);
                    let inner = results.into_iter().map(|r| Selection { anchor: r.start + 1, head: r.end - 1 }).collect();
                    return self.select(inner, Reveal::Fit, cx);
                }
                let quote = open == close;
                let pairs = self.selections.iter().all(|s| {
                    let free = next(s).is_none_or(|n| n.is_whitespace() || ")]},;:".contains(n));
                    let alone = !quote || previous(s).is_none_or(|p| !p.is_alphanumeric() && p != open);
                    free && alone
                });
                if pairs {
                    self.edit_selections(true, cx, |_, range| (range, format!("{open}{close}")));
                    let inner = self.selections.iter().map(|s| Selection::caret(s.head - close.len_utf8())).collect();
                    self.select(inner, Reveal::Fit, cx);
                    return self.after_typing(c, cx);
                }
            }
            // A closing brace on a blank line lines up with its block.
            if "})]".contains(c) {
                let unit = self.indent_unit(cx);
                self.edit_selections(true, cx, |b, range| {
                    let start = b.line_range(b.line_of(range.start)).start;
                    let before = &b.text()[start..range.start];
                    let keep = if !before.is_empty() && before.trim().is_empty() { before.strip_suffix(unit.as_str()).unwrap_or(before).len() } else { before.len() };
                    (start + keep..range.end, c.to_string())
                });
                return self.after_typing(c, cx);
            }
        }
        self.edit_selections(true, cx, |_, range| (range, text.clone()));
        if let Some(c) = typed {
            self.after_typing(c, cx);
        }
    }

    fn after_typing(&mut self, c: char, cx: &mut Context<Self>) {
        self.guess(Some(c), cx);
        // Right after `from` or `join` the tables are the whole question.
        if c == ' ' && self.completer.is_some() {
            let before = self.buffer.read(cx).text()[..self.head()].trim_end().rsplit(char::is_whitespace).next().unwrap_or("").to_lowercase();
            if matches!(before.as_str(), "from" | "join" | "into" | "update") {
                return self.request_completion(true, cx);
            }
        }
        if self.mode != Mode::Code {
            return;
        }
        if !Settings::of(cx).complete_while_typing {
            // Only what the user asked for stays up to date.
            if self.completion.is_some() { self.filter_completion(cx) }
            if c == '(' || c == ',' { self.request_signature(cx) }
            return;
        }
        if c == '/' && self.path_typed(cx).is_some() {
            return self.request_completion(false, cx);
        }
        if c.is_alphanumeric() || c == '_' {
            if self.completion.is_some() {
                self.filter_completion(cx);
            }
            if self.completion.is_none() {
                self.request_completion(false, cx);
            }
        } else if self.completion.as_ref().is_some_and(|m| m.plain) && "-$/".contains(c) {
            self.filter_completion(cx);
        } else if "\"'{ $".contains(c) && self.plugins(cx).is_some_and(|(path, plugins)| { let at = self.position(cx).line as usize; let b = self.buffer.read(cx); plugins.read(cx).completes(&path, &b.text()[b.line_range(at).start..self.head()]) }) {
            // Where only a plugin can help, nothing needs to be typed first.
            self.completion = None;
            self.request_completion(false, cx);
        } else if c == '.' || c == ':' {
            self.completion = None;
            self.request_completion(false, cx);
        } else {
            self.completion = None;
            if c == '(' || c == ',' {
                self.request_signature(cx);
            }
        }
    }

    pub fn indent_unit(&self, cx: &App) -> String {
        match &self.buffer.read(cx).manifest {
            Some(m) if m.hard_tabs => "\t".into(),
            Some(m) => " ".repeat(m.indent),
            None => "    ".into(),
        }
    }

    fn newline(&mut self, _: &Newline, _: &mut Window, cx: &mut Context<Self>) {
        if self.mode == Mode::Line {
            return cx.emit(EditorEvent::Confirm);
        }
        if let Some(menu) = &self.completion {
            // A word that is already complete needs a new line, not itself.
            let done = !menu.touched && self.buffer.read(cx).text().get(menu.start..self.head()) == Some(menu.item(menu.selected).insert.as_str());
            if !done {
                return self.accept_completion(cx);
            }
            self.completion = None;
        }
        let unit = self.indent_unit(cx);
        let mut split = false;
        let buffer = self.buffer.read(cx);
        if let [s] = self.selections[..] {
            let before = buffer.text()[..s.range().start].trim_end_matches([' ', '\t']).chars().next_back();
            let after = buffer.text()[s.range().end..].chars().next();
            split = matches!((before, after), (Some('{'), Some('}')) | (Some('('), Some(')')) | (Some('['), Some(']')));
        }
        self.edit_selections(false, cx, |b, range| {
            let line = b.line_range(b.line_of(range.start));
            let before = &b.text()[line.start..range.start];
            let mut indent: String = before.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
            let base = indent.clone();
            let last = before.trim_end().chars().next_back();
            let python = b.manifest.as_ref().is_some_and(|m| m.id == "python") && last == Some(':');
            if matches!(last, Some('{' | '(' | '[')) || python {
                indent.push_str(&unit);
            }
            (range, if split { format!("\n{indent}\n{base}") } else { format!("\n{indent}") })
        });
        if split {
            let buffer = self.buffer.read(cx);
            let line = buffer.line_of(self.head()).saturating_sub(1);
            let end = buffer.line_range(line).end;
            self.select(vec![Selection::caret(end)], Reveal::Fit, cx);
        }
        self.guess(None, cx);
    }

    fn open_line(&mut self, above: bool, cx: &mut Context<Self>) {
        let buffer = self.buffer.read(cx);
        let line = buffer.line_of(self.head());
        let range = buffer.line_range(line);
        let indent: String = buffer.line(line).chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        let (at, text) = if above { (range.start, format!("{indent}\n")) } else { (range.end, format!("\n{indent}")) };
        let results = self.replace(vec![(at..at, text)], false, cx);
        if let Some(range) = results.first() {
            let caret = if above { range.end - 1 } else { range.end };
            self.select(vec![Selection::caret(caret)], Reveal::Fit, cx);
        }
    }

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        self.edit_selections(true, cx, |b, range| {
            if !range.is_empty() {
                return (range, String::new());
            }
            let text = b.text();
            let previous = text[..range.start].chars().next_back();
            let next = text[range.start..].chars().next();
            if let (Some(p), Some(n)) = (previous, next)
                && OPEN.contains(&(p, n))
            {
                return (range.start - p.len_utf8()..range.start + n.len_utf8(), String::new());
            }
            // In leading spaces, remove one indent.
            let line = b.line_range(b.line_of(range.start));
            let before = &text[line.start..range.start];
            let width = b.manifest.as_ref().map_or(4, |m| m.indent);
            if !before.is_empty() && before.bytes().all(|b| b == b' ') {
                let remove = if before.len() % width == 0 { width } else { before.len() % width };
                return (range.start - remove..range.start, String::new());
            }
            (previous_boundary(text, range.start)..range.start, String::new())
        });
        if self.completion.is_some() {
            self.filter_completion(cx);
        }
        self.guess(None, cx);
    }

    fn delete_to(&mut self, cx: &mut Context<Self>, target: impl Fn(&Buffer, usize) -> usize) {
        self.completion = None;
        self.edit_selections(false, cx, |b, range| {
            if !range.is_empty() {
                return (range, String::new());
            }
            let to = target(b, range.start);
            (range.start.min(to)..range.start.max(to), String::new())
        });
    }

    fn selected_lines(&self, buffer: &Buffer) -> Vec<Range<usize>> {
        let mut blocks: Vec<Range<usize>> = Vec::new();
        let mut sorted = self.selections.clone();
        sorted.sort_by_key(|s| s.range().start);
        for s in sorted {
            let range = s.range();
            let (first, mut last) = (buffer.line_of(range.start), buffer.line_of(range.end));
            if last > first && range.end == buffer.line_range(last).start {
                last -= 1;
            }
            match blocks.last_mut() {
                Some(block) if first <= block.end => block.end = block.end.max(last + 1),
                _ => blocks.push(first..last + 1),
            }
        }
        blocks
    }

    /// Edits lines and keeps every selection on its text.
    fn edit_keeping_selections(&mut self, edits: Vec<(Range<usize>, String)>, cx: &mut Context<Self>) {
        let mut changes: Vec<(usize, usize, usize)> = edits.iter().map(|(r, t)| (r.start, r.len(), t.len())).collect();
        changes.sort_by_key(|c| std::cmp::Reverse(c.0));
        let selections: Vec<Selection> =
            self.selections.iter().map(|s| Selection { anchor: map_offset(s.anchor, &changes), head: map_offset(s.head, &changes) }).collect();
        if !self.replace(edits, false, cx).is_empty() {
            self.select(selections, Reveal::Fit, cx);
            let selections = self.selections.clone();
            self.buffer.update(cx, |b, _| b.set_after(&selections));
        }
    }

    fn tab(&mut self, _: &Tab, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode != Mode::Code {
            return window.focus_next(cx);
        }
        if self.ghost.is_some() && self.completion.as_ref().is_none_or(|m| !m.touched) {
            return self.accept_ghost(false, cx);
        }
        if self.completion.is_some() {
            return self.accept_completion(cx);
        }
        if !self.stops.is_empty() {
            let stop = self.stops.remove(0);
            return self.select(vec![Selection { anchor: stop.start, head: stop.end }], Reveal::Fit, cx);
        }
        let unit = self.indent_unit(cx);
        let buffer = self.buffer.read(cx);
        if self.selections.iter().any(|s| buffer.text()[s.range()].contains('\n')) {
            let edits = self
                .selected_lines(buffer)
                .into_iter()
                .flatten()
                .filter(|l| !buffer.line(*l).is_empty())
                .map(|l| {
                    let at = buffer.line_range(l).start;
                    (at..at, unit.clone())
                })
                .collect();
            self.edit_keeping_selections(edits, cx);
        } else if unit == "\t" {
            self.edit_selections(true, cx, |_, range| (range, "\t".into()));
        } else {
            let width = unit.len();
            self.edit_selections(true, cx, |b, range| {
                let column = range.start - b.line_range(b.line_of(range.start)).start;
                (range, " ".repeat(width - column % width))
            });
        }
    }

    fn outdent(&mut self, _: &Outdent, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode != Mode::Code {
            return window.focus_prev(cx);
        }
        let width = self.indent_unit(cx).len().max(4);
        let buffer = self.buffer.read(cx);
        let edits = self
            .selected_lines(buffer)
            .into_iter()
            .flatten()
            .filter_map(|l| {
                let line = buffer.line(l);
                let remove = if line.starts_with('\t') { 1 } else { line.bytes().take(width).take_while(|b| *b == b' ').count() };
                let at = buffer.line_range(l).start;
                (remove > 0).then(|| (at..at + remove, String::new()))
            })
            .collect();
        self.edit_keeping_selections(edits, cx);
    }

    pub fn toggle_comment(&mut self, _: &ToggleComment, _: &mut Window, cx: &mut Context<Self>) {
        let buffer = self.buffer.read(cx);
        let Some(manifest) = buffer.manifest.clone() else { return };
        let lines: Vec<usize> = self.selected_lines(buffer).into_iter().flatten().filter(|l| !buffer.line(*l).trim().is_empty()).collect();
        if lines.is_empty() {
            return;
        }
        let mut edits = Vec::new();
        if let Some(token) = &manifest.line_comment {
            let commented = lines.iter().all(|l| buffer.line(*l).trim_start().starts_with(token.as_str()));
            let column = lines.iter().map(|l| buffer.line(*l).len() - buffer.line(*l).trim_start().len()).min().unwrap_or(0);
            for l in &lines {
                let (line, start) = (buffer.line(*l), buffer.line_range(*l).start);
                if commented {
                    let at = line.len() - line.trim_start().len();
                    let extra = line[at + token.len()..].starts_with(' ') as usize;
                    edits.push((start + at..start + at + token.len() + extra, String::new()));
                } else {
                    edits.push((start + column..start + column, format!("{token} ")));
                }
            }
        } else if let Some((open, close)) = &manifest.block_comment {
            let range = buffer.line_range(lines[0]).start..buffer.line_range(*lines.last().unwrap()).end;
            let text = buffer.text()[range.clone()].to_string();
            let trimmed = text.trim();
            match trimmed.strip_prefix(open.as_str()).and_then(|t| t.strip_suffix(close.as_str())) {
                Some(inner) => edits.push((range, text.replace(trimmed, inner.trim()))),
                None => edits.push((range, text.replace(trimmed, &format!("{open} {trimmed} {close}")))),
            }
        }
        let single = lines.len() == 1 && self.selections.len() == 1 && self.selections[0].is_empty();
        self.edit_keeping_selections(edits, cx);
        if single {
            // Like the original: the caret steps down, so a run of lines can be commented quickly.
            self.move_vertically(1, false, cx);
        }
    }

    fn move_lines(&mut self, down: bool, cx: &mut Context<Self>) {
        let buffer = self.buffer.read(cx);
        let blocks = self.selected_lines(buffer);
        let [block] = &blocks[..] else { return };
        let (first, last) = (block.start, block.end - 1);
        if (down && last + 1 >= buffer.line_count()) || (!down && first == 0) {
            return;
        }
        let body = buffer.line_range(first).start..buffer.line_range(last).end;
        let other = buffer.line_range(if down { last + 1 } else { first - 1 });
        let (text, neighbour) = (buffer.text()[body.clone()].to_string(), buffer.text()[other.clone()].to_string());
        let shift = neighbour.len() as isize + 1;
        let selections = self
            .selections
            .iter()
            .map(|s| {
                let m = |at: usize| (at as isize + if down { shift } else { -shift }) as usize;
                Selection { anchor: m(s.anchor), head: m(s.head) }
            })
            .collect();
        let edit = if down { (body.start..other.end, format!("{neighbour}\n{text}")) } else { (other.start..body.end, format!("{text}\n{neighbour}")) };
        self.replace(vec![edit], false, cx);
        self.select(selections, Reveal::Fit, cx);
    }

    fn duplicate(&mut self, _: &Duplicate, _: &mut Window, cx: &mut Context<Self>) {
        let buffer = self.buffer.read(cx);
        if self.selections.iter().all(|s| s.is_empty()) {
            let edits = self
                .selected_lines(buffer)
                .into_iter()
                .map(|block| {
                    let range = buffer.line_range(block.start).start..buffer.line_range(block.end - 1).end;
                    (range.start..range.start, format!("{}\n", &buffer.text()[range]))
                })
                .collect();
            self.edit_keeping_selections(edits, cx);
        } else {
            let edits = self.selections.iter().map(|s| (s.range().end..s.range().end, buffer.text()[s.range()].to_string())).collect();
            let results = self.replace(edits, false, cx);
            self.select(results.into_iter().map(|r| Selection { anchor: r.start, head: r.end }).collect(), Reveal::Fit, cx);
        }
    }

    fn copy_text(&self, cx: &App) -> (String, bool) {
        let buffer = self.buffer.read(cx);
        if self.selections.iter().all(|s| s.is_empty()) {
            let line = buffer.line_of(self.head());
            return (format!("{}\n", buffer.line(line)), true);
        }
        let mut sorted = self.selections.clone();
        sorted.sort_by_key(|s| s.range().start);
        (sorted.iter().map(|s| &buffer.text()[s.range()]).collect::<Vec<_>>().join("\n"), false)
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let (text, _) = self.copy_text(cx);
        crate::workspace::places::Clips::add(&text, cx);
        cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(text));
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        let (text, line) = self.copy_text(cx);
        crate::workspace::places::Clips::add(&text, cx);
        cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(text));
        if line {
            self.delete_line(&DeleteLine, window, cx);
        } else {
            self.edit_selections(false, cx, |_, range| (range, String::new()));
        }
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = cx.read_clipboard(ClipboardKind::Standard).and_then(|item| item.text()) else { return };
        let text = text.replace("\r\n", "\n");
        let text = if self.mode == Mode::Line { text.trim_end_matches('\n').replace('\n', " ") } else { text };
        // One copied line per caret goes back one per caret.
        let parts: Vec<String> = text.split('\n').map(str::to_string).collect();
        if self.selections.len() > 1 && parts.len() == self.selections.len() {
            let mut sorted = self.selections.clone();
            sorted.sort_by_key(|s| s.range().start);
            let results = self.replace(sorted.iter().zip(parts).map(|(s, t)| (s.range(), t)).collect(), false, cx);
            return self.select(results.iter().map(|r| Selection::caret(r.end)).collect(), Reveal::Fit, cx);
        }
        self.edit_selections(false, cx, |_, range| (range, text.clone()));
    }

    fn delete_line(&mut self, _: &DeleteLine, _: &mut Window, cx: &mut Context<Self>) {
        let buffer = self.buffer.read(cx);
        let edits: Vec<(Range<usize>, String)> = self
            .selected_lines(buffer)
            .into_iter()
            .map(|block| {
                let mut range = buffer.line_range(block.start).start..buffer.line_range(block.end - 1).end;
                if range.end < buffer.len() {
                    range.end += 1;
                } else if range.start > 0 {
                    range.start -= 1;
                }
                (range, String::new())
            })
            .collect();
        let results = self.replace(edits, false, cx);
        self.select(results.iter().map(|r| Selection::caret(r.end)).collect(), Reveal::Fit, cx);
    }

    pub fn undo_edit(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(selections) = self.buffer.update(cx, |b, cx| b.undo(cx)) {
            self.own_edits += 1;
            self.completion = None;
            let selections = if selections.is_empty() { self.selections.clone() } else { selections };
            self.select(selections, Reveal::Fit, cx);
        }
    }

    pub fn redo_edit(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(selections) = self.buffer.update(cx, |b, cx| b.redo(cx)) {
            self.own_edits += 1;
            self.select(selections, Reveal::Fit, cx);
        }
    }

    fn extend_selection(&mut self, _: &ExtendSelection, _: &mut Window, cx: &mut Context<Self>) {
        let buffer = self.buffer.read(cx);
        let previous = self.selections.clone();
        let grown = previous
            .iter()
            .map(|s| {
                let range = s.range();
                let word = buffer.word_at(range.start);
                let next = if s.is_empty() && !word.is_empty() {
                    Some(word)
                } else {
                    buffer.tree().and_then(|t| syntax::enclosing(t, range.clone()))
                };
                next.map_or(*s, |r| Selection { anchor: r.start, head: r.end })
            })
            .collect();
        let mut history = std::mem::take(&mut self.grown);
        history.push(previous);
        let scroll = self.scroll;
        self.select(grown, Reveal::Fit, cx);
        self.reveal = None;
        self.scroll = scroll;
        self.grown = history;
    }

    fn shrink_selection(&mut self, _: &ShrinkSelection, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(previous) = self.grown.pop() {
            let history = std::mem::take(&mut self.grown);
            self.select(previous, Reveal::Fit, cx);
            self.grown = history;
        }
    }

    fn select_next_occurrence(&mut self, _: &SelectNextOccurrence, _: &mut Window, cx: &mut Context<Self>) {
        let buffer = self.buffer.read(cx);
        let last = *self.selections.last().unwrap();
        if last.is_empty() {
            let word = buffer.word_at(last.head);
            return self.select(vec![Selection { anchor: word.start, head: word.end }], Reveal::Fit, cx);
        }
        let needle = &buffer.text()[last.range()];
        let taken = |r: &Range<usize>| self.selections.iter().any(|s| s.range() == *r);
        let from = last.range().end;
        let found = buffer.text()[from..]
            .match_indices(needle)
            .map(|(i, m)| from + i..from + i + m.len())
            .chain(buffer.text().match_indices(needle).map(|(i, m)| i..i + m.len()))
            .find(|r| !taken(r));
        if let Some(range) = found {
            let mut selections = self.selections.clone();
            selections.push(Selection { anchor: range.start, head: range.end });
            self.select(selections, Reveal::Fit, cx);
        }
    }

    fn select_all_occurrences(&mut self, _: &SelectAllOccurrences, _: &mut Window, cx: &mut Context<Self>) {
        let buffer = self.buffer.read(cx);
        let last = *self.selections.last().unwrap();
        let range = if last.is_empty() { buffer.word_at(last.head) } else { last.range() };
        if range.is_empty() {
            return;
        }
        let needle = &buffer.text()[range];
        let all = buffer.text().match_indices(needle).map(|(i, m)| Selection { anchor: i, head: i + m.len() }).take(5000).collect();
        self.select(all, Reveal::Fit, cx);
        self.reveal = None;
    }

    fn add_caret(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.clone() else { return };
        let buffer = self.buffer.read(cx);
        let s = *self.selections.last().unwrap();
        let line = buffer.line_of(s.head);
        let target = if down { line + 1 } else { line.wrapping_sub(1) };
        if target >= buffer.line_count() {
            return;
        }
        let column = visual_column(buffer.line(line), s.head - buffer.line_range(line).start, layout.tab);
        let at = buffer.line_range(target).start + column_to_byte(buffer.line(target), column, layout.tab);
        let mut selections = self.selections.clone();
        selections.push(Selection::caret(at));
        self.select(selections, Reveal::Fit, cx);
    }

    fn escape(&mut self, _: &Escape, _: &mut Window, cx: &mut Context<Self>) {
        let ghost = self.ghost.take().is_some();
        if self.completion.take().is_some() || self.card.take().is_some() || ghost {
            return cx.notify();
        }
        self.stops.clear();
        if self.selections.len() > 1 {
            let last = *self.selections.last().unwrap();
            return self.select(vec![last], Reveal::Fit, cx);
        }
        if self.mode == Mode::Code && !self.selections[0].is_empty() {
            let caret = Selection::caret(self.head());
            return self.select(vec![caret], Reveal::Fit, cx);
        }
        cx.emit(EditorEvent::Cancelled);
        cx.propagate();
    }

    /// Applies edits from a language server.
    pub fn apply_text_edits(&mut self, edits: &[TextEdit], cx: &mut Context<Self>) {
        let buffer = self.buffer.read(cx);
        let edits: Vec<(Range<usize>, String)> =
            edits.iter().map(|e| (buffer.offset(e.start)..buffer.offset(e.end), e.text.replace("\r\n", "\n"))).collect();
        let scroll = self.scroll;
        self.edit_keeping_selections(edits, cx);
        self.scroll = scroll;
        self.reveal = None;
    }

    // ---------------------------------------------------------------- code intelligence

    /// What the text itself offers: names after a dot, else words nearby, keywords, and names from the index.
    fn local_completions(&self, prefix: &str, start: usize, cx: &App) -> Vec<Completion> {
        use phoenix_core::suggest;
        let buffer = self.buffer.read(cx);
        let text = buffer.text();
        let (text, at) = if text.len() > 1 << 20 { let r = nearby(text, start); (&text[r.clone()], start - r.start) } else { (text, start) };
        // Words of a file say nothing about order, so nearness does.
        let item = |rank: usize, label: String, detail: String, kind: u8| Completion {
            filter: label.clone(),
            sort: format!("{rank:06}"),
            insert: label.clone(),
            label,
            detail,
            kind,
            is_snippet: false,
            replace: None,
            extra: Vec::new(),
            raw: serde_json::Value::Null,
        };
        let before = text[..at].trim_end_matches(['.', ':']);
        if before.len() < at {
            let from = before.char_indices().rev().take_while(|c| c.1.is_alphanumeric() || c.1 == '_').last().map_or(before.len(), |c| c.0);
            return suggest::members(text, &before[from..], at).into_iter().enumerate().map(|(i, n)| item(i, n, String::new(), 5)).collect();
        }
        let mut items: Vec<Completion> = suggest::words(text, at, prefix, 1500).into_iter().enumerate().map(|(i, w)| item(i, w, String::new(), 1)).collect();
        for word in buffer.keywords() {
            if !items.iter().take(200).any(|i| i.label == *word) {
                items.push(item(40, word.clone(), String::new(), 14));
            }
        }
        if prefix.len() > 1
            && let Some(index) = self.project.as_ref().and_then(|p| p.upgrade()).and_then(|p| p.read(cx).index.clone())
        {
            for (i, hit) in index.find_symbols(prefix, false, 30).into_iter().enumerate() {
                let known = items.iter_mut().find(|k| k.label == hit.name);
                let detail = hit.path.rsplit('/').next().unwrap_or_default().to_string();
                match known {
                    Some(known) => known.detail = detail,
                    None => items.push(item(100 + i, hit.name, detail, 3)),
                }
            }
        }
        items
    }

    /// The path being written in quotes at the caret, if it looks like one: (where it starts, the text).
    fn path_typed(&self, cx: &App) -> Option<(usize, String)> {
        let buffer = self.buffer.read(cx);
        let head = self.head();
        let line = buffer.line_range(buffer.line_of(head)).start;
        let before = &buffer.text()[line..head];
        let from = before.rfind(['"', '\'', '`', '(', ' ', '='])? + 1;
        let typed = &before[from..];
        let quoted = matches!(before.as_bytes()[from - 1], b'"' | b'\'' | b'`');
        let looks = typed.starts_with("./") || typed.starts_with("../") || (quoted && typed.contains('/') && !typed.contains("//"));
        looks.then(|| (line + from, typed.to_string()))
    }

    /// Whether the caret is in a comment or a string, where a list of names only gets in the way.
    fn in_prose(&self, cx: &App) -> bool {
        let buffer = self.buffer.read(cx);
        let at = self.head().saturating_sub(1);
        let Some(mut node) = buffer.tree().and_then(|t| t.root_node().descendant_for_byte_range(at, at + 1)) else { return false };
        for _ in 0..4 {
            let kind = node.kind();
            if kind.contains("comment") || (kind.contains("string") && !kind.contains("substitution") && buffer.manifest.as_ref().is_some_and(|m| !["yaml", "json", "toml"].contains(&m.id.as_str()))) {
                return true;
            }
            if kind.contains("interpolation") || kind.contains("substitution") {
                return false;
            }
            match node.parent() { Some(parent) => node = parent, None => break }
        }
        false
    }

    // ---------------------------------------------------------------- grey text

    /// Guesses how the line goes on. What is typed along the guess keeps it, without a flicker.
    fn guess(&mut self, typed: Option<char>, cx: &mut Context<Self>) {
        let head = self.head();
        let kept = match (self.ghost.take(), typed) {
            (Some((at, text)), Some(c)) if at + c.len_utf8() == head => text.strip_prefix(c).filter(|t| !t.trim().is_empty()).map(str::to_string),
            _ => None,
        };
        self.ghost = kept.map(|t| (head, t));
        self.guessing = Task::ready(());
        let buffer = self.buffer.read(cx);
        let wanted = self.mode == Mode::Code && Settings::of(cx).inline_suggestions && self.selections.len() == 1 && buffer.len() < 1 << 20
            && buffer.manifest.as_ref().is_some_and(|m| m.id != "markdown")
            && !buffer.path.as_ref().and_then(|p| p.file_name()).is_some_and(|n| n.to_string_lossy().starts_with(".env"));
        if !wanted {
            return;
        }
        let Some(path) = buffer.path.clone() else { return };
        let index = self.project.as_ref().and_then(|p| p.upgrade()).and_then(|p| p.read(cx).index.clone());
        let (text, corpus) = (self.buffer.update(cx, |b, _| b.snapshot()), self.corpus.clone());
        self.guessing = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(45)).await;
            let work = cx.background_executor().spawn(async move {
                let corpus = corpus.unwrap_or_else(|| {
                    let files = index.map(|i| { let file = path.strip_prefix(&i.root).unwrap_or(&path).to_string_lossy().to_string(); phoenix_core::suggest::neighbours(&i.files(), &file, &i.root) }).unwrap_or_default();
                    let mut size = 0;
                    std::sync::Arc::new(files.into_iter().filter(|f| std::fs::metadata(f).is_ok_and(|m| m.len() < 100_000)).take_while(|f| { size += std::fs::metadata(f).map_or(0, |m| m.len()); size < 1_500_000 }).filter_map(|f| std::fs::read_to_string(f).ok()).collect())
                });
                (phoenix_core::suggest::rest_of_line(&text, head, &corpus), corpus)
            });
            let (guess, corpus) = work.await;
            let _ = this.update(cx, |this, cx| {
                this.corpus = Some(corpus);
                if this.focused && this.head() == head && this.selections.len() == 1 && this.selections[0].is_empty() {
                    this.ghost = guess.map(|g| (head, g));
                    cx.notify();
                }
            });
        });
    }

    fn accept_ghost(&mut self, one_word: bool, cx: &mut Context<Self>) {
        let Some((at, text)) = self.ghost.take() else { return };
        let end = if one_word { word_right(&text, 0).max(1) } else { text.len() };
        let end = phoenix_core::lsp::floor_boundary(&text, end).max(text.chars().next().map_or(0, char::len_utf8));
        self.completion = None;
        let results = self.replace(vec![(at..at, text[..end].to_string())], false, cx);
        let Some(done) = results.first() else { return };
        self.select(vec![Selection::caret(done.end)], Reveal::Fit, cx);
        if end < text.len() {
            self.ghost = Some((done.end, text[end..].to_string()));
        } else {
            self.guess(None, cx);
        }
    }

    pub fn request_completion(&mut self, manual: bool, cx: &mut Context<Self>) {
        let head = self.head();
        let start = self.buffer.read(cx).word_at(head).start;
        // A plugin may know better than a language server what goes into this text.
        if self.mode == Mode::Code && let Some((path, plugins)) = self.plugins(cx) {
            let line = self.position(cx).line;
            let from = self.buffer.read(cx).line_range(line as usize).start;
            let before = self.buffer.read(cx).text()[from..head].to_string();
            if let Some(answer) = plugins.update(cx, |p, cx| p.complete(&path, before.clone(), line, cx)) {
                self.request = cx.spawn(async move |this, cx| {
                    let items = answer.await;
                    let _ = this.update(cx, |this, cx| {
                        if this.head() != head {
                            return;
                        }
                        if items.is_empty() {
                            return this.complete_as_usual(manual, cx);
                        }
                        // The longest end of the line that one of the answers starts with: names here may hold - and $.
                        let typed = before.char_indices().map(|(i, _)| i).find(|i| { let t = before[*i..].to_lowercase(); items.iter().any(|(l, _)| l.to_lowercase().starts_with(&t)) }).unwrap_or(before.len());
                        let start = if typed < before.len() { from + typed } else { start };
                        let items = items.into_iter().enumerate().map(|(i, (label, detail))| Completion { filter: label.clone(), sort: format!("{i:05}"), insert: label.clone(), label, detail, kind: 6, is_snippet: false, replace: None, extra: Vec::new(), raw: serde_json::Value::Null }).collect();
                        this.completion = Some(CompletionMenu { all: items, shown: Vec::new(), selected: 0, start, scroll: UniformListScrollHandle::new(), plain: true, touched: false, early: false });
                        this.filter_completion(cx);
                    });
                });
                return;
            }
        }
        self.complete_as_usual(manual, cx)
    }

    /// The file's path and the plugins of its project.
    fn plugins(&self, cx: &App) -> Option<(std::path::PathBuf, Entity<crate::plugins::Plugins>)> {
        Some((self.buffer.read(cx).path.clone()?, self.project.as_ref()?.upgrade()?.read(cx).plugins.clone()?))
    }

    fn complete_as_usual(&mut self, manual: bool, cx: &mut Context<Self>) {
        let head = self.head();
        let start = self.buffer.read(cx).word_at(head).start;
        let prefix = self.buffer.read(cx).text()[start..head].to_string();
        let after_dot = self.buffer.read(cx).text()[..start].ends_with(['.', ':']);
        if self.mode == Mode::Code && self.completer.is_none() && let Some((from, typed)) = self.path_typed(cx) {
            let (path, root) = (self.buffer.read(cx).path.clone(), self.project.as_ref().and_then(|p| p.upgrade()).and_then(|p| p.read(cx).root.clone()));
            let found = path.map(|p| phoenix_core::suggest::paths(&typed, &p, root.as_deref())).unwrap_or_default();
            if !found.is_empty() {
                let start = from + typed.rfind('/').map_or(0, |i| i + 1);
                let items = found.into_iter().enumerate().map(|(i, (name, folder))| Completion {
                    label: name.clone(), detail: String::new(), kind: if folder { 19 } else { 17 }, filter: name.clone(), sort: format!("{i:06}"), insert: name,
                    is_snippet: false, replace: None, extra: Vec::new(), raw: serde_json::Value::Null,
                }).collect();
                self.completion = Some(CompletionMenu { all: items, shown: Vec::new(), selected: 0, start, scroll: UniformListScrollHandle::new(), plain: true, touched: false, early: false });
                return self.filter_completion(cx);
            }
        }
        if !manual && prefix.is_empty() && !after_dot {
            return;
        }
        if let Some(completer) = self.completer.clone() {
            let items = completer(self.buffer.read(cx).text(), head, cx);
            return self.show_completion(items, start, cx);
        }
        // Plain text and prose: only when asked.
        if !manual && (self.in_prose(cx) || self.buffer.read(cx).manifest.as_ref().is_none_or(|m| m.id == "markdown")) {
            return;
        }
        let position = self.position(cx);
        let buffer = self.buffer.clone();
        let session = self.project.as_ref().and_then(|p| p.upgrade()).and_then(|project| project.update(cx, |p, cx| p.session(&buffer, true, cx)));
        // One letter fits nearly every word, so the text alone waits for the second.
        let enough = manual || after_dot || prefix.chars().count() > 1;
        let Some((server, language, document)) = session else {
            if enough {
                let items = self.local_completions(&prefix, start, cx);
                self.show_completion(items, start, cx);
            }
            return;
        };
        self.request = cx.spawn(async move |this, cx| {
            if !manual {
                cx.background_executor().timer(Duration::from_millis(25)).await;
            }
            let mut answer = Box::pin(ask(|reply| server.complete(language, document, position, reply)));
            // A server that is starting or busy must not keep anyone waiting: what the text knows shows first.
            let patience = Box::pin(cx.background_executor().timer(Duration::from_millis(130)));
            let answer = match futures::future::select(&mut answer, patience).await {
                futures::future::Either::Left((answer, _)) => answer,
                futures::future::Either::Right(_) => {
                    let shown = this.update(cx, |this, cx| {
                        if enough && this.completion.is_none() && this.word_start(cx) == start {
                            let typed = this.buffer.read(cx).text()[start..this.head()].to_string();
                            let items = this.local_completions(&typed, start, cx);
                            this.show_completion(items, start, cx);
                            if let Some(menu) = &mut this.completion { menu.early = true }
                        }
                    });
                    if shown.is_err() { return }
                    answer.await
                }
            };
            let _ = this.update(cx, |this, cx| {
                if this.word_start(cx) != start {
                    return;
                }
                match answer {
                    Ok(Ok(items)) if !items.is_empty() => this.show_completion(items, start, cx),
                    _ if enough && this.completion.is_none() => {
                        let typed = this.buffer.read(cx).text()[start..this.head()].to_string();
                        let items = this.local_completions(&typed, start, cx);
                        this.show_completion(items, start, cx);
                    }
                    _ => {}
                }
            });
        });
    }

    fn word_start(&self, cx: &App) -> usize {
        self.buffer.read(cx).word_at(self.head()).start
    }

    fn show_completion(&mut self, mut items: Vec<Completion>, start: usize, cx: &mut Context<Self>) {
        // Snippets apply where a statement could start, not after a dot.
        if self.mode == Mode::Code && !self.buffer.read(cx).text()[..start].ends_with(['.', ':']) && let Some(snippets) = cx.try_global::<crate::plugins::Snippets>() {
            let language = self.buffer.read(cx).manifest.as_ref().map(|m| m.id.clone()).unwrap_or_default();
            items.extend(snippets.0.iter().filter(|s| s.languages.is_empty() || s.languages.contains(&language)).map(|s| Completion {
                label: s.prefix.clone(),
                detail: s.title.clone(),
                kind: 15,
                filter: s.prefix.clone(),
                sort: format!("~{}", s.prefix),
                insert: s.body.clone(),
                is_snippet: true,
                replace: None,
                extra: Vec::new(),
                raw: serde_json::Value::Null,
            }));
        }
        // The answer of a server takes the place of the first list, and the choice made there stays.
        let chosen = self.completion.as_ref().filter(|m| m.early && m.touched).map(|m| m.item(m.selected).label.clone());
        self.completion = Some(CompletionMenu { all: items, shown: Vec::new(), selected: 0, start, scroll: UniformListScrollHandle::new(), plain: false, touched: chosen.is_some(), early: false });
        self.filter_completion(cx);
        if let (Some(label), Some(menu)) = (chosen, &mut self.completion)
            && let Some(at) = (0..menu.shown.len()).find(|i| menu.item(*i).label == label)
        {
            menu.selected = at;
            menu.scroll.scroll_to_item(at, ScrollStrategy::Nearest);
        }
    }

    fn filter_completion(&mut self, cx: &mut Context<Self>) {
        let head = self.head();
        let Some(menu) = &mut self.completion else { return };
        let buffer = self.buffer.read(cx);
        let Some(typed) = (menu.start <= head).then(|| buffer.text().get(menu.start..head)).flatten() else {
            self.completion = None;
            return;
        };
        if typed.contains(|c: char| !c.is_alphanumeric() && c != '_' && !(menu.plain && "-$/.".contains(c))) {
            self.completion = None;
            return cx.notify();
        }
        let mut shown: Vec<(i32, usize, Vec<usize>)> = menu
            .all
            .iter()
            .enumerate()
            .filter_map(|(i, item)| {
                let (score, positions) = phoenix_core::fuzzy::matches(typed, item.filter.trim_start_matches(['&', '*']))?;
                Some((score, i, if item.filter == item.label || item.label.starts_with(&item.filter) { positions } else { Vec::new() }))
            })
            .collect();
        let all = &menu.all;
        // What was chosen before is likely to be wanted again.
        let learned = cx.try_global::<Learned>();
        let often = |i: usize| learned.and_then(|l| l.0.get(&all[i].label)).copied().unwrap_or(0).min(4);
        shown.sort_by(|a, b| (b.0 / 100 + often(b.1)).cmp(&(a.0 / 100 + often(a.1))).then_with(|| all[a.1].sort.cmp(&all[b.1].sort)));
        shown.truncate(200);
        // A menu that only repeats what was typed is noise.
        let pointless = shown.is_empty() || (shown.len() == 1 && all[shown[0].1].insert == typed);
        menu.shown = shown.into_iter().map(|(_, i, positions)| (i, positions)).collect();
        menu.selected = 0;
        menu.scroll.scroll_to_item(0, ScrollStrategy::Top);
        if pointless {
            self.completion = None;
        }
        cx.notify();
    }

    pub fn accept_completion(&mut self, cx: &mut Context<Self>) {
        let Some(menu) = self.completion.take() else { return };
        let item = menu.item(menu.selected).clone();
        *cx.default_global::<Learned>().0.entry(item.label.clone()).or_default() += 1;
        self.ghost = None;
        let head = self.head();
        let buffer = self.buffer.read(cx);
        let range = match item.replace {
            // The document moved on since the server answered; its start still holds.
            Some((start, _)) => buffer.offset(start).min(head)..head,
            None => menu.start..head,
        };
        let (text, stops) = if item.is_snippet { expand_snippet(&item.insert) } else { (item.insert.clone(), Vec::new()) };
        let mut edits: Vec<(Range<usize>, String)> =
            item.extra.iter().map(|e| (buffer.offset(e.start)..buffer.offset(e.end), e.text.clone())).filter(|(r, _)| r.end <= range.start || r.start >= range.end).collect();
        let main = range.start;
        edits.push((range, text));
        let mut order: Vec<usize> = edits.iter().map(|e| e.0.start).collect();
        order.sort_unstable();
        let place = order.iter().position(|s| *s == main).unwrap_or(0);
        let results = self.replace(edits, false, cx);
        let Some(inserted) = results.get(place).cloned() else { return };
        let mut stops: Vec<Range<usize>> = stops.into_iter().map(|s| s.start + inserted.start..s.end + inserted.start).collect();
        let first = if stops.is_empty() { inserted.end..inserted.end } else { stops.remove(0) };
        self.select(vec![Selection { anchor: first.start, head: first.end }], Reveal::Fit, cx);
        self.stops = stops;
        if self.buffer.read(cx).text()[..first.start].ends_with('(') {
            self.request_signature(cx);
        }
    }

    fn request_signature(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.as_ref().and_then(|p| p.upgrade()) else { return };
        let (position, at, buffer) = (self.position(cx), self.head(), self.buffer.clone());
        let Some((server, language, document)) = project.update(cx, |p, cx| p.session(&buffer, true, cx)) else { return };
        self.card_request = cx.spawn(async move |this, cx| {
            let answer = ask(|reply| server.signature(language, document, position, reply)).await;
            let _ = this.update(cx, |this, cx| {
                this.card = match answer {
                    Ok(Ok(Some((label, active)))) => Some(Card::Signature { at, label, active }),
                    _ => None,
                };
                cx.notify();
            });
        });
    }

    pub fn show_doc(&mut self, offset: usize, delay: Duration, start_server: bool, cx: &mut Context<Self>) {
        let position = self.buffer.read(cx).position(offset);
        let problem = self.buffer.read(cx).diagnostic_at(position).map(|d| d.message.clone());
        let Some(project) = self.project.as_ref().and_then(|p| p.upgrade()) else { return };
        let buffer = self.buffer.clone();
        // While stopped, a name under the pointer means its value.
        let stopped = project.read(cx).debug.as_ref().filter(|d| d.paused.is_some()).map(|d| (d.session.clone(), d.frames.get(d.frame).map(|f| f.id)));
        let name = {
            let b = buffer.read(cx);
            let word = b.word_at(offset);
            let start = b.text()[..word.start].rfind(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.')).map_or(0, |i| i + b.text()[i..].chars().next().unwrap().len_utf8());
            b.text()[start..word.end].trim_start_matches('.').to_string()
        };
        self.card_request = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            if let Some((session, frame)) = stopped.filter(|_| name.starts_with(|c: char| c.is_alphabetic() || c == '_')) {
                let answer = ask(|reply| session.evaluate(&name, frame, "hover", reply)).await;
                if let Ok(Ok(value)) = answer {
                    let text = format!("```\n{name} = {}\n```\n{}", value.value, value.kind);
                    let _ = this.update(cx, |this, cx| {
                        this.card = Some(Card::Doc { at: offset, text });
                        cx.notify();
                    });
                    return;
                }
            }
            let session = project.update(cx, |p, cx| if start_server || p.server_running(&buffer, cx) { p.session(&buffer, true, cx) } else { None });
            let doc = match session {
                Some((server, language, document)) => {
                    ask(|reply| server.hover(language, document, position, reply)).await.ok().and_then(Result::ok).unwrap_or_default()
                }
                None => String::new(),
            };
            let text = [problem.unwrap_or_default(), doc].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n---\n\n");
            let _ = this.update(cx, |this, cx| {
                this.card = (!text.is_empty()).then_some(Card::Doc { at: offset, text });
                cx.notify();
            });
        });
    }

    pub fn hide_doc(&mut self, cx: &mut Context<Self>) {
        self.card_request = Task::ready(());
        if matches!(self.card, Some(Card::Doc { .. })) {
            self.card = None;
            cx.notify();
        }
    }

    fn refresh_hints(&mut self, cx: &mut Context<Self>) {
        if self.mode != Mode::Code || !Settings::of(cx).inlay_hints {
            return;
        }
        let Some(project) = self.project.as_ref().and_then(|p| p.upgrade()) else { return };
        let buffer = self.buffer.clone();
        self.hints = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(700)).await;
            let session = project.update(cx, |p, cx| if p.server_running(&buffer, cx) { p.session(&buffer, false, cx) } else { None });
            let Some((server, language, document)) = session else { return };
            if !server.supports("inlayHintProvider") {
                return;
            }
            let (version, lines) = (document.version, document.text.lines().count() as u32);
            if let Ok(Ok(mut hints)) = ask(|reply| server.inlay_hints(language, document, (0, lines), reply)).await {
                hints.sort();
                let _ = this.update(cx, |this, cx| {
                    this.buffer.update(cx, |b, cx| {
                        if b.version == version && b.hints != hints {
                            b.hints = hints;
                            cx.notify();
                        }
                    })
                });
            }
        });
    }

    pub fn server_ready(&mut self, cx: &mut Context<Self>) {
        self.refresh_hints(cx);
    }

    pub fn jump_problem(&mut self, forward: bool, cx: &mut Context<Self>) {
        let here = self.position(cx);
        let buffer = self.buffer.read(cx);
        let mut spots: Vec<Position> = buffer.diagnostics.iter().map(|d| d.start).collect();
        spots.sort();
        let next = if forward { spots.iter().find(|p| **p > here).or(spots.first()) } else { spots.iter().rev().find(|p| **p < here).or(spots.last()) };
        if let Some(position) = next.copied() {
            self.go_to(position, cx);
            let head = self.head();
            self.show_doc(head, Duration::ZERO, false, cx);
        }
    }

    fn jump_change(&mut self, forward: bool, cx: &mut Context<Self>) {
        let here = self.position(cx).line;
        let hunks = &self.buffer.read(cx).hunks;
        let next = if forward { hunks.iter().find(|h| h.new.start > here).or(hunks.first()) } else { hunks.iter().rev().find(|h| h.new.end <= here && h.new.start < here).or(hunks.last()) };
        if let Some(line) = next.map(|h| h.new.start) {
            self.go_to(Position { line, column: 0 }, cx);
        }
    }

    pub fn toggle_fold_at(&mut self, line: u32, cx: &mut Context<Self>) {
        if let Some(at) = self.folded.iter().position(|f| f.0 == line) {
            self.folded.remove(at);
        } else if let Some(fold) = self.buffer.read(cx).folds.iter().rev().find(|f| f.0 <= line && line <= f.1).copied() {
            self.folded.retain(|f| !(fold.0 <= f.0 && f.1 <= fold.1));
            self.folded.push(fold);
            self.folded.sort();
            let start = self.buffer.read(cx).line_range(fold.0 as usize).end;
            let buffer = self.buffer.read(cx);
            let inside = |s: &Selection| (fold.0 as usize + 1..=fold.1 as usize).contains(&buffer.line_of(s.head));
            if self.selections.iter().any(inside) {
                self.selections = vec![Selection::caret(start)];
            }
        }
        cx.notify();
    }

    fn matching_brace(&mut self, _: &MatchingBrace, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, other)) = self.brace_pair(cx) {
            self.select(vec![Selection::caret(other)], Reveal::Fit, cx);
        }
    }

    /// The brace beside the caret and its partner.
    pub fn brace_pair(&self, cx: &App) -> Option<(usize, usize)> {
        let buffer = self.buffer.read(cx);
        if self.mode != Mode::Code || self.selections.len() != 1 || !self.selections[0].is_empty() {
            return None;
        }
        let (text, head) = (buffer.text().as_bytes(), self.head());
        let at = [head, head.wrapping_sub(1)].into_iter().find(|i| text.get(*i).is_some_and(|b| b"()[]{}".contains(b)))?;
        let (open, close, forward) = match text[at] {
            b'(' => (b'(', b')', true),
            b'[' => (b'[', b']', true),
            b'{' => (b'{', b'}', true),
            b')' => (b'(', b')', false),
            b']' => (b'[', b']', false),
            _ => (b'{', b'}', false),
        };
        let mut depth = 0i32;
        let mut step = |i: usize| -> bool {
            if text[i] == open {
                depth += if forward { 1 } else { -1 };
            } else if text[i] == close {
                depth += if forward { -1 } else { 1 };
            }
            depth == 0
        };
        let found = if forward { (at..text.len().min(at + 200_000)).find(|i| step(*i)) } else { (at.saturating_sub(200_000)..=at).rev().find(|i| step(*i)) };
        found.map(|other| (at, other))
    }

    // ---------------------------------------------------------------- mouse

    pub fn mouse_down(&mut self, offset: usize, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.completion = None;
        self.goal = None;
        self.grown.clear();
        let modifiers = event.modifiers;
        if self.mode == Mode::Code && modifiers.secondary(cx) && !modifiers.alt && !modifiers.shift {
            self.select(vec![Selection::caret(offset)], Reveal::Fit, cx);
            return cx.emit(EditorEvent::GoToDefinition);
        }
        let buffer = self.buffer.read(cx);
        match event.click_count {
            2 => {
                let word = buffer.word_at(offset);
                self.drag = Some(Drag::Word(word.start, word.end));
                self.select(vec![Selection { anchor: word.start, head: word.end }], Reveal::Fit, cx);
            }
            3 => {
                let line = buffer.line_of(offset);
                let range = buffer.line_range(line);
                self.drag = Some(Drag::Line(line));
                let head = (range.end + 1).min(buffer.len());
                self.select(vec![Selection { anchor: range.start, head }], Reveal::Fit, cx);
            }
            _ if modifiers.shift => {
                self.drag = Some(Drag::Caret);
                let anchor = self.selections.last().unwrap().anchor;
                self.select(vec![Selection { anchor, head: offset }], Reveal::Fit, cx);
            }
            _ if modifiers.alt => {
                self.drag = Some(Drag::Caret);
                let mut selections = self.selections.clone();
                selections.push(Selection::caret(offset));
                self.select(selections, Reveal::Fit, cx);
            }
            _ => {
                self.drag = Some(Drag::Caret);
                self.select(vec![Selection::caret(offset)], Reveal::Fit, cx);
            }
        }
    }

    pub fn mouse_drag(&mut self, offset: usize, cx: &mut Context<Self>) {
        let Some(drag) = self.drag else { return };
        let buffer = self.buffer.read(cx);
        let last = *self.selections.last().unwrap();
        let next = match drag {
            Drag::Caret => Selection { anchor: last.anchor, head: offset },
            Drag::Word(start, end) => {
                let word = buffer.word_at(offset);
                if offset < start { Selection { anchor: end, head: word.start } } else { Selection { anchor: start, head: word.end.max(end) } }
            }
            Drag::Line(line) => {
                let here = buffer.line_of(offset);
                let end = |l: usize| (buffer.line_range(l).end + 1).min(buffer.len());
                if here < line { Selection { anchor: end(line), head: buffer.line_range(here).start } } else { Selection { anchor: buffer.line_range(line).start, head: end(here) } }
            }
        };
        if next != last {
            let mut selections = self.selections.clone();
            *selections.last_mut().unwrap() = next;
            self.select(selections, Reveal::Fit, cx);
        }
    }

    pub fn mouse_up(&mut self) {
        self.drag = None;
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    // ---------------------------------------------------------------- key bindings

    pub fn register(&self, element: Div, cx: &mut Context<Self>) -> Div {
        macro_rules! moves {
            ($element:expr, $($action:ident => ($extend:expr, $step:expr)),* $(,)?) => {
                $element$(.on_action(cx.listener(|this, _: &$action, _, cx| this.move_carets($extend, cx, $step))))*
            };
        }
        fn left(b: &Buffer, s: Selection) -> usize {
            if s.is_empty() { previous_boundary(b.text(), s.head) } else { s.range().start }
        }
        fn right(b: &Buffer, s: Selection) -> usize {
            if s.is_empty() { next_boundary(b.text(), s.head) } else { s.range().end }
        }
        let element = moves!(element,
            Left => (false, left), Right => (false, right),
            SelectLeft => (true, |b, s| previous_boundary(b.text(), s.head)), SelectRight => (true, |b, s| next_boundary(b.text(), s.head)),
            WordLeft => (false, |b, s| word_left(b.text(), s.head)), SelectWordLeft => (true, |b, s| word_left(b.text(), s.head)), SelectWordRight => (true, |b, s| word_right(b.text(), s.head)),
            LineStart => (false, |b, s| smart_start(b, s.head)), SelectLineStart => (true, |b, s| smart_start(b, s.head)),
            LineEnd => (false, |b, s| b.line_range(b.line_of(s.head)).end), SelectLineEnd => (true, |b, s| b.line_range(b.line_of(s.head)).end),
            DocStart => (false, |_, _| 0), DocEnd => (false, |b, _| b.len()),
            SelectDocStart => (true, |_, _| 0), SelectDocEnd => (true, |b, _| b.len()),
        );
        element
            .on_action(cx.listener(|this, _: &Up, _, cx| match (&mut this.completion, this.mode) {
                (Some(menu), _) => {
                    menu.touched = true;
                    menu.selected = menu.selected.checked_sub(1).unwrap_or(menu.shown.len() - 1);
                    menu.scroll.scroll_to_item(menu.selected, ScrollStrategy::Nearest);
                    cx.notify();
                }
                (None, Mode::Line) => cx.propagate(),
                _ => this.move_vertically(-1, false, cx),
            }))
            .on_action(cx.listener(|this, _: &Down, _, cx| match (&mut this.completion, this.mode) {
                (Some(menu), _) => {
                    menu.touched = true;
                    menu.selected = (menu.selected + 1) % menu.shown.len();
                    menu.scroll.scroll_to_item(menu.selected, ScrollStrategy::Nearest);
                    cx.notify();
                }
                (None, Mode::Line) => cx.propagate(),
                _ => this.move_vertically(1, false, cx),
            }))
            .on_action(cx.listener(|this, _: &WordRight, _, cx| {
                if this.ghost.is_some() { this.accept_ghost(true, cx) } else { this.move_carets(false, cx, |b, s| word_right(b.text(), s.head)) }
            }))
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.move_vertically(-1, true, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.move_vertically(1, true, cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| {
                let rows = this.layout.as_ref().map_or(20, |l| l.rows_visible.saturating_sub(2)) as i64;
                if this.mode == Mode::Line { cx.propagate() } else { this.move_vertically(-rows, false, cx) }
            }))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| {
                let rows = this.layout.as_ref().map_or(20, |l| l.rows_visible.saturating_sub(2)) as i64;
                if this.mode == Mode::Line { cx.propagate() } else { this.move_vertically(rows, false, cx) }
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                let len = this.buffer.read(cx).len();
                let scroll = this.scroll;
                this.select(vec![Selection { anchor: 0, head: len }], Reveal::Fit, cx);
                this.reveal = None;
                this.scroll = scroll;
            }))
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(|this, _: &Delete, _, cx| this.delete_to(cx, |b, at| next_boundary(b.text(), at))))
            .on_action(cx.listener(|this, _: &DeleteWordLeft, _, cx| this.delete_to(cx, |b, at| word_left(b.text(), at))))
            .on_action(cx.listener(|this, _: &DeleteWordRight, _, cx| this.delete_to(cx, |b, at| word_right(b.text(), at))))
            .on_action(cx.listener(|this, _: &DeleteToLineStart, _, cx| this.delete_to(cx, |b, at| b.line_range(b.line_of(at)).start)))
            .on_action(cx.listener(Self::delete_line))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(|this, _: &NewlineBelow, _, cx| this.open_line(false, cx)))
            .on_action(cx.listener(|this, _: &NewlineAbove, _, cx| this.open_line(true, cx)))
            .on_action(cx.listener(Self::tab))
            .on_action(cx.listener(Self::outdent))
            .on_action(cx.listener(Self::undo_edit))
            .on_action(cx.listener(Self::redo_edit))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::duplicate))
            .on_action(cx.listener(|this, _: &MoveLineUp, _, cx| this.move_lines(false, cx)))
            .on_action(cx.listener(|this, _: &MoveLineDown, _, cx| this.move_lines(true, cx)))
            .on_action(cx.listener(|this, _: &SortLines, _, cx| {
                let buffer = this.buffer.read(cx);
                let range = this.selections.last().map_or(0..0, |s| s.range());
                // Without a selection, the block of lines around the caret.
                let (mut from, mut to) = (buffer.line_of(range.start), buffer.line_of(range.end.max(range.start + 1) - 1));
                if range.is_empty() {
                    while from > 0 && !buffer.line(from - 1).trim().is_empty() { from -= 1 }
                    while to + 1 < buffer.line_count() && !buffer.line(to + 1).trim().is_empty() { to += 1 }
                }
                let mut lines: Vec<String> = (from..=to).map(|l| buffer.line(l).to_string()).collect();
                let sorted = lines.is_sorted();
                // A second time turns it round.
                if sorted { lines.reverse() } else { lines.sort() }
                let span = buffer.line_range(from).start..buffer.line_range(to).end;
                let results = this.replace(vec![(span, lines.join("\n"))], false, cx);
                this.select(results.iter().map(|r| Selection { anchor: r.start, head: r.end, ..Selection::caret(r.end) }).collect(), Reveal::Fit, cx);
            }))
            .on_action(cx.listener(|this, _: &JoinLines, _, cx| {
                let buffer = this.buffer.read(cx);
                let line = buffer.line_of(this.head());
                if line + 1 < buffer.line_count() {
                    let end = buffer.line_range(line).end;
                    let next = buffer.line(line + 1);
                    let skip = next.len() - next.trim_start().len();
                    let glue = if next.trim().is_empty() { "" } else { " " };
                    let results = this.replace(vec![(end..end + 1 + skip, glue.into())], false, cx);
                    this.select(results.iter().map(|r| Selection::caret(r.start)).collect(), Reveal::Fit, cx);
                }
            }))
            .on_action(cx.listener(Self::toggle_comment))
            .on_action(cx.listener(Self::extend_selection))
            .on_action(cx.listener(Self::shrink_selection))
            .on_action(cx.listener(Self::select_next_occurrence))
            .on_action(cx.listener(Self::select_all_occurrences))
            .on_action(cx.listener(|this, _: &AddCaretAbove, _, cx| this.add_caret(false, cx)))
            .on_action(cx.listener(|this, _: &AddCaretBelow, _, cx| this.add_caret(true, cx)))
            .on_action(cx.listener(Self::escape))
            .on_action(cx.listener(|this, _: &Complete, _, cx| this.request_completion(true, cx)))
            .on_action(cx.listener(|this, _: &QuickDoc, _, cx| {
                let head = this.head();
                this.show_doc(head, Duration::ZERO, true, cx)
            }))
            .on_action(cx.listener(|this, _: &ParameterInfo, _, cx| this.request_signature(cx)))
            .on_action(cx.listener(|this, _: &NextProblem, _, cx| this.jump_problem(true, cx)))
            .on_action(cx.listener(|this, _: &PreviousProblem, _, cx| this.jump_problem(false, cx)))
            .on_action(cx.listener(|this, _: &NextChange, _, cx| this.jump_change(true, cx)))
            .on_action(cx.listener(|this, _: &PreviousChange, _, cx| this.jump_change(false, cx)))
            .on_action(cx.listener(|this, _: &ToggleFold, _, cx| {
                let line = this.position(cx).line;
                this.toggle_fold_at(line, cx)
            }))
            .on_action(cx.listener(|this, _: &FoldAll, _, cx| {
                let folds = this.buffer.read(cx).folds.clone();
                let mut top: Vec<(u32, u32)> = Vec::new();
                for fold in folds {
                    if top.last().is_none_or(|last| fold.0 > last.1) {
                        top.push(fold);
                    }
                }
                this.folded = top;
                this.scroll.y = 0.;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &UnfoldAll, _, cx| {
                this.folded.clear();
                cx.notify();
            }))
            .on_action(cx.listener(Self::matching_brace))
            .on_action(cx.listener(|this, _: &ToggleCase, _, cx| {
                this.edit_selections(false, cx, |b, range| {
                    let range = if range.is_empty() { b.word_at(range.start) } else { range };
                    let text = &b.text()[range.clone()];
                    let changed = if text.chars().any(char::is_lowercase) { text.to_uppercase() } else { text.to_lowercase() };
                    (range, changed)
                })
            }))
    }
}

// ---------------------------------------------------------------- text helpers

/// Where an offset ends up after changes listed last-position-first.
fn map_offset(at: usize, changes: &[(usize, usize, usize)]) -> usize {
    changes.iter().fold(at, |at, &(start, removed, inserted)| {
        if at < start || (at == start && removed == 0 && inserted == 0) {
            at
        } else if at >= start + removed {
            at + inserted - removed
        } else {
            start + inserted.min(at - start)
        }
    })
}

pub fn previous_boundary(text: &str, at: usize) -> usize {
    GraphemeCursor::new(at, text.len(), true).prev_boundary(text, 0).ok().flatten().unwrap_or(0)
}

pub fn next_boundary(text: &str, at: usize) -> usize {
    GraphemeCursor::new(at, text.len(), true).next_boundary(text, 0).ok().flatten().unwrap_or(text.len())
}

fn class(c: char) -> u8 {
    if c == '\n' {
        3
    } else if c.is_whitespace() {
        0
    } else if c.is_alphanumeric() || c == '_' {
        1
    } else {
        2
    }
}

fn word_left(text: &str, at: usize) -> usize {
    let mut chars = text[..at].char_indices().rev().peekable();
    while chars.peek().is_some_and(|(_, c)| class(*c) == 0) {
        chars.next();
    }
    let Some(&(first, c)) = chars.peek() else { return 0 };
    if class(c) == 3 {
        return first;
    }
    chars.take_while(|(_, d)| class(*d) == class(c)).last().map_or(first, |(i, _)| i)
}

fn word_right(text: &str, at: usize) -> usize {
    let mut chars = text[at..].char_indices().peekable();
    while chars.peek().is_some_and(|(_, c)| class(*c) == 0) {
        chars.next();
    }
    let Some(&(first, c)) = chars.peek() else { return text.len() };
    if class(c) == 3 {
        return at + first + 1;
    }
    chars.find(|(_, d)| class(*d) != class(c)).map_or(text.len(), |(i, _)| at + i)
}

/// First non-blank character, or column zero when already there.
fn smart_start(buffer: &Buffer, at: usize) -> usize {
    let line = buffer.line_of(at);
    let start = buffer.line_range(line).start;
    let text = buffer.line(line);
    let first = start + text.len() - text.trim_start().len();
    if at == first { start } else { first }
}

fn visual_column(line: &str, byte: usize, tab: usize) -> f32 {
    let mut column = 0;
    for c in line[..byte.min(line.len())].chars() {
        column += if c == '\t' { tab - column % tab } else { 1 };
    }
    column as f32
}

fn column_to_byte(line: &str, target: f32, tab: usize) -> usize {
    let mut column = 0;
    for (i, c) in line.char_indices() {
        if column as f32 >= target {
            return i;
        }
        column += if c == '\t' { tab - column % tab } else { 1 };
    }
    line.len()
}

/// Turns `for ${1:i} := range ${2:x} {\n\t$0\n}` into text and the places Tab visits.
fn expand_snippet(source: &str) -> (String, Vec<Range<usize>>) {
    let mut out = String::new();
    let mut stops: Vec<(u32, Range<usize>)> = Vec::new();
    fn parse(chars: &mut std::iter::Peekable<std::str::Chars>, out: &mut String, stops: &mut Vec<(u32, Range<usize>)>, nested: bool) {
        while let Some(c) = chars.next() {
            match c {
                '\\' => out.extend(chars.next()),
                '}' if nested => return,
                '$' => {
                    let braced = chars.peek() == Some(&'{');
                    if braced {
                        chars.next();
                    }
                    let mut digits = String::new();
                    while let Some(d) = chars.peek().filter(|d| d.is_ascii_digit()) {
                        digits.push(*d);
                        chars.next();
                    }
                    let start = out.len();
                    if braced {
                        match chars.next() {
                            Some(':') => parse(chars, out, stops, true),
                            Some('|') => {
                                let choice: String = chars.by_ref().take_while(|c| *c != '}').collect();
                                out.push_str(choice.trim_end_matches('|').split(',').next().unwrap_or_default());
                            }
                            _ => {}
                        }
                    }
                    if let Ok(number) = digits.parse() {
                        stops.push((number, start..out.len()));
                    }
                }
                _ => out.push(c),
            }
        }
    }
    parse(&mut source.chars().peekable(), &mut out, &mut stops, false);
    stops.sort_by_key(|(number, _)| if *number == 0 { u32::MAX } else { *number });
    stops.dedup_by_key(|(number, _)| *number);
    (out, stops.into_iter().map(|(_, range)| range).collect())
}

#[cfg(test)]
mod tests {
    use super::{expand_snippet, map_offset, word_left, word_right};

    #[test]
    fn snippets_expand() {
        let (text, stops) = expand_snippet("Errorf(${1:format string}, ${2:a ...any})$0");
        assert_eq!(text, "Errorf(format string, a ...any)");
        assert_eq!(stops, vec![7..20, 22..30, 31..31]);
    }

    #[test]
    fn offsets_follow_edits() {
        assert_eq!(map_offset(10, &[(4, 0, 3)]), 13);
        assert_eq!(map_offset(2, &[(4, 0, 3)]), 2);
        assert_eq!(map_offset(6, &[(4, 4, 0)]), 4);
    }

    #[test]
    fn words_move_like_an_ide() {
        let text = "foo.barBaz  (x)";
        assert_eq!(word_right(text, 0), 3);
        assert_eq!(word_right(text, 4), 10);
        assert_eq!(word_left(text, 12), 4);
    }
}
