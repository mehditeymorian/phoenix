//! One open file: its text, undo history, syntax tree and everything drawn from them.
use gpui::*;
use phoenix_core::git::{self, Hunk};
use phoenix_core::lsp::{Diagnostic, Document, Position, Severity};
use phoenix_core::pack::{Loaded, Manifest, Registry};
use phoenix_core::syntax::{self, Runnable, Symbol};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tree_sitter::Tree;

/// Larger files open as plain text.
const MAX_SYNTAX: usize = 2 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
}

impl Selection {
    pub fn caret(at: usize) -> Self {
        Self { anchor: at, head: at }
    }
    pub fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }
}

#[derive(Debug, Clone)]
struct Change {
    start: usize,
    removed: String,
    inserted: String,
}

struct Group {
    /// In the order they were applied: last position first.
    changes: Vec<Change>,
    before: Vec<Selection>,
    after: Vec<Selection>,
    typing: bool,
    at: Instant,
}

pub enum BufferEvent {
    /// (start, removed length, inserted length), in the order applied.
    Edited(Vec<(usize, usize, usize)>),
    Saved,
    /// Colours, problems, change marks or structure changed.
    Refreshed,
    /// The syntax was looked at again.
    Checked,
}

pub struct Buffer {
    pub path: Option<PathBuf>,
    text: String,
    starts: Vec<usize>,
    snapshot: Option<Arc<str>>,
    pub version: i32,
    saved_version: i32,
    disk_time: Option<SystemTime>,
    /// The file changed on disk while it had unsaved edits.
    pub conflict: bool,
    pub read_only: bool,
    undo: Vec<Group>,
    redo: Vec<Group>,
    pub manifest: Option<Arc<Manifest>>,
    pack: Option<Arc<Loaded>>,
    tree: Option<Tree>,
    pub diagnostics: Vec<Diagnostic>,
    /// What the grammar alone finds wrong. The project decides whether it is shown.
    pub syntax: Vec<Diagnostic>,
    checking: Task<()>,
    pub hints: Vec<(Position, String)>,
    head: Option<Arc<str>>,
    pub hunks: Vec<Hunk>,
    pub symbols: Vec<Symbol>,
    pub runnables: Vec<Runnable>,
    pub folds: Vec<(u32, u32)>,
    /// What plugins draw here, by plugin.
    pub marks: std::collections::BTreeMap<String, Vec<crate::plugins::Mark>>,
    /// Offsets of brackets and their depth, when a plugin wants them coloured.
    pub brackets: Vec<(usize, Option<u8>)>,
    crlf: bool,
    /// Lines added or removed since last asked, as (after this line, how many).
    pub moves: Vec<(u32, i64)>,
    analysis: Task<()>,
    /// The project whose local history follows this file.
    pub history: Option<PathBuf>,
}

impl EventEmitter<BufferEvent> for Buffer {}

fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0).chain(text.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i + 1)).collect()
}

impl Buffer {
    pub fn new(path: Option<PathBuf>, text: String, packs: Option<&Registry>, cx: &mut Context<Self>) -> Self {
        let crlf = text.contains("\r\n");
        let text = if crlf { text.replace("\r\n", "\n") } else { text };
        let pack = path.as_ref().filter(|_| text.len() <= MAX_SYNTAX).and_then(|p| packs?.load_for_path(p));
        let manifest = path.as_ref().and_then(|p| packs?.for_path(p));
        let disk_time = path.as_ref().and_then(|p| std::fs::metadata(p).ok()?.modified().ok());
        let mut buffer = Self {
            starts: line_starts(&text),
            text,
            path,
            snapshot: None,
            version: 1,
            saved_version: 1,
            disk_time,
            conflict: false,
            read_only: false,
            undo: Vec::new(),
            redo: Vec::new(),
            manifest,
            pack,
            tree: None,
            diagnostics: Vec::new(),
            syntax: Vec::new(),
            checking: Task::ready(()),
            hints: Vec::new(),
            head: None,
            hunks: Vec::new(),
            symbols: Vec::new(),
            runnables: Vec::new(),
            folds: Vec::new(),
            marks: Default::default(),
            brackets: Vec::new(),
            crlf,
            moves: Vec::new(),
            analysis: Task::ready(()),
            history: None,
        };
        // Small files are coloured before their first frame; large ones a moment later.
        if buffer.text.len() < 400_000 {
            buffer.reparse(None);
        }
        buffer.analyse(Duration::ZERO, cx);
        buffer.check_syntax(Duration::from_millis(30), cx);
        buffer
    }

    pub fn plain(text: &str, cx: &mut Context<Self>) -> Self {
        Self::new(None, text.to_string(), None, cx)
    }

    pub fn load(path: &Path, packs: &Registry, cx: &mut Context<Self>) -> anyhow::Result<Self> {
        let bytes = std::fs::read(path)?;
        anyhow::ensure!(bytes.len() < 64 << 20, "this file is larger than 64 MB");
        anyhow::ensure!(!bytes.iter().take(8192).any(|b| *b == 0), "this is a binary file");
        Ok(Self::new(Some(path.to_path_buf()), String::from_utf8_lossy(&bytes).into_owned(), Some(packs), cx))
    }

    // ---------------------------------------------------------------- text

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn snapshot(&mut self) -> Arc<str> {
        self.snapshot.get_or_insert_with(|| self.text.as_str().into()).clone()
    }

    pub fn document(&mut self) -> Option<Document> {
        Some(Document { path: self.path.clone()?, version: self.version, text: self.snapshot() })
    }

    pub fn len(&self) -> usize {
        self.text.len()
    }

    pub fn line_count(&self) -> usize {
        self.starts.len()
    }

    /// Byte range of a line, without its newline.
    pub fn line_range(&self, line: usize) -> Range<usize> {
        let line = line.min(self.starts.len() - 1);
        let end = self.starts.get(line + 1).map_or(self.text.len(), |next| next - 1);
        self.starts[line]..end
    }

    pub fn line(&self, line: usize) -> &str {
        &self.text[self.line_range(line)]
    }

    pub fn line_of(&self, offset: usize) -> usize {
        self.starts.partition_point(|&s| s <= offset) - 1
    }

    pub fn position(&self, offset: usize) -> Position {
        let line = self.line_of(offset);
        Position { line: line as u32, column: (offset - self.starts[line]) as u32 }
    }

    pub fn offset(&self, position: Position) -> usize {
        if position.line as usize >= self.starts.len() {
            return self.text.len();
        }
        let range = self.line_range(position.line as usize);
        let line = &self.text[range.clone()];
        range.start + phoenix_core::lsp::floor_boundary(line, position.column as usize)
    }

    pub fn word_at(&self, offset: usize) -> Range<usize> {
        let word = |c: char| c.is_alphanumeric() || c == '_';
        let start = self.text[..offset].char_indices().rev().take_while(|(_, c)| word(*c)).last().map_or(offset, |(i, _)| i);
        let end = self.text[offset..].char_indices().find(|(_, c)| !word(*c)).map_or(self.text.len(), |(i, _)| offset + i);
        start..end
    }

    pub fn is_dirty(&self) -> bool {
        self.version != self.saved_version
    }

    // ---------------------------------------------------------------- editing

    /// Applies non-overlapping edits as one undo step and returns where each insertion ended up.
    pub fn edit(
        &mut self,
        mut edits: Vec<(Range<usize>, String)>,
        before: &[Selection],
        typing: bool,
        cx: &mut Context<Self>,
    ) -> Vec<Range<usize>> {
        if edits.is_empty() || self.read_only {
            return Vec::new();
        }
        edits.sort_by_key(|(range, _)| (range.start, range.end));
        let mut results = Vec::with_capacity(edits.len());
        let mut shift = 0isize;
        for (range, text) in &edits {
            let start = (range.start as isize + shift) as usize;
            results.push(start..start + text.len());
            shift += text.len() as isize - range.len() as isize;
        }
        let changes: Vec<Change> = edits
            .into_iter()
            .rev()
            .map(|(range, inserted)| Change { start: range.start, removed: self.text[range].to_string(), inserted })
            .collect();
        self.apply(&changes);
        let after: Vec<Selection> = results.iter().map(|r| Selection::caret(r.end)).collect();
        let joins = typing
            && self.undo.last().is_some_and(|g| g.typing && g.at.elapsed() < Duration::from_millis(900) && g.changes.len() < 400)
            && !changes.iter().any(|c| c.inserted.contains('\n'));
        let summary = changes.iter().map(|c| (c.start, c.removed.len(), c.inserted.len())).collect();
        if joins {
            let group = self.undo.last_mut().unwrap();
            group.changes.extend(changes);
            group.after = after;
            group.at = Instant::now();
        } else {
            self.undo.push(Group { changes, before: before.to_vec(), after, typing, at: Instant::now() });
        }
        self.redo.clear();
        self.finish_edit(summary, cx);
        results
    }

    /// Lets the editor record where carets really went, for redo.
    pub fn set_after(&mut self, selections: &[Selection]) {
        if let Some(group) = self.undo.last_mut() {
            group.after = selections.to_vec();
        }
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) -> Option<Vec<Selection>> {
        let group = self.undo.pop()?;
        let reversed: Vec<Change> = group
            .changes
            .iter()
            .rev()
            .map(|c| Change { start: c.start, removed: c.inserted.clone(), inserted: c.removed.clone() })
            .collect();
        self.apply(&reversed);
        let before = group.before.clone();
        self.redo.push(group);
        self.finish_edit(reversed.iter().map(|c| (c.start, c.removed.len(), c.inserted.len())).collect(), cx);
        Some(before)
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) -> Option<Vec<Selection>> {
        let group = self.redo.pop()?;
        let changes = group.changes.clone();
        self.apply(&changes);
        let after = group.after.clone();
        self.undo.push(group);
        self.finish_edit(changes.iter().map(|c| (c.start, c.removed.len(), c.inserted.len())).collect(), cx);
        Some(after)
    }

    fn apply(&mut self, changes: &[Change]) {
        for change in changes {
            let (start, old_end) = (change.start, change.start + change.removed.len());
            let point = |starts: &[usize], offset: usize| {
                let line = starts.partition_point(|&s| s <= offset) - 1;
                (line, offset - starts[line])
            };
            let (from, to) = (point(&self.starts, start), point(&self.starts, old_end));
            self.text.replace_range(start..old_end, &change.inserted);
            let delta = change.inserted.len() as isize - change.removed.len() as isize;
            for start in &mut self.starts[to.0 + 1..] {
                *start = (*start as isize + delta) as usize;
            }
            let added: Vec<usize> =
                change.inserted.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| start + i + 1).collect();
            let line_delta = added.len() as i64 - (to.0 - from.0) as i64;
            self.starts.splice(from.0 + 1..to.0 + 1, added);
            let new_end = start + change.inserted.len();
            if let Some(tree) = &mut self.tree {
                tree.edit(&syntax::input_edit(start, old_end, new_end, [from, to, point(&self.starts, new_end)]));
            }
            for bracket in self.brackets.iter_mut().filter(|b| b.0 >= old_end) {
                bracket.0 = bracket.0 + new_end - old_end;
            }
            // Keep marks beside their lines until fresh ones arrive.
            if line_delta != 0 {
                self.moves.push((from.0 as u32, line_delta));
                let moved = |line: u32| if line as usize > from.0 { (line as i64 + line_delta).max(0) as u32 } else { line };
                for item in &mut self.diagnostics {
                    item.start.line = moved(item.start.line);
                    item.end.line = moved(item.end.line);
                }
                for mark in self.marks.values_mut().flatten() {
                    mark.line = moved(mark.line);
                }
                for runnable in &mut self.runnables {
                    runnable.line = moved(runnable.line);
                }
                for (position, _) in &mut self.hints {
                    position.line = moved(position.line);
                }
                for hunk in &mut self.hunks {
                    hunk.new = moved(hunk.new.start)..moved(hunk.new.end);
                }
            }
            self.hints.retain(|(p, _)| p.line as usize != from.0);
        }
    }

    fn finish_edit(&mut self, summary: Vec<(usize, usize, usize)>, cx: &mut Context<Self>) {
        self.version += 1;
        self.snapshot = None;
        if self.text.len() < 400_000 {
            self.reparse(self.tree.clone());
        }
        self.analyse(Duration::from_millis(180), cx);
        self.check_syntax(Duration::from_millis(550), cx);
        cx.emit(BufferEvent::Edited(summary));
        cx.notify();
    }

    /// Replaces everything, keeping unchanged parts so carets and undo stay sensible.
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = text.replace("\r\n", "\n");
        if text == self.text {
            return;
        }
        let edits = line_edits(&self.text, &text);
        self.edit(edits, &[], false, cx);
    }

    // ---------------------------------------------------------------- files

    pub fn save(&mut self, cx: &mut Context<Self>) -> anyhow::Result<()> {
        let Some(path) = self.path.clone() else { return Ok(()) };
        let text = if self.crlf { self.text.replace('\n', "\r\n") } else { self.text.clone() };
        // Written in place: keeps permissions, symlinks and hard links.
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let before = self.history.is_some().then(|| std::fs::read_to_string(&path).ok()).flatten();
        if let Some(root) = self.history.clone() {
            let (path, new) = (path.clone(), text.clone());
            cx.background_executor()
                .spawn(async move {
                    if let Some(old) = before {
                        phoenix_core::history::record(&root, &path, &old, "");
                    }
                    phoenix_core::history::record(&root, &path, &new, "");
                })
                .detach();
        }
        std::fs::write(&path, text)?;
        self.saved_version = self.version;
        self.conflict = false;
        self.disk_time = std::fs::metadata(&path).ok().and_then(|m| m.modified().ok());
        cx.emit(BufferEvent::Saved);
        cx.notify();
        Ok(())
    }

    /// Picks up changes made by other programs. Never discards unsaved edits.
    pub fn check_disk(&mut self, cx: &mut Context<Self>) {
        let Some(path) = &self.path else { return };
        let time = std::fs::metadata(path).ok().and_then(|m| m.modified().ok());
        if time.is_none() || time == self.disk_time {
            return;
        }
        let Ok(text) = std::fs::read_to_string(path) else { return };
        self.disk_time = time;
        if text.replace("\r\n", "\n") == self.text {
            self.saved_version = self.version;
        } else if self.is_dirty() {
            self.conflict = true;
        } else {
            self.set_text(&text, cx);
            self.saved_version = self.version;
            cx.emit(BufferEvent::Saved);
        }
        cx.notify();
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.saved_version = self.version;
        self.disk_time = None;
        self.conflict = false;
        self.check_disk(cx);
    }

    // ---------------------------------------------------------------- analysis

    fn reparse(&mut self, old: Option<Tree>) {
        if let Some(pack) = &self.pack {
            self.tree = syntax::parse(pack, &self.text, old.as_ref());
        }
    }

    /// The language's keywords, for completion.
    pub fn keywords(&self) -> &[String] {
        self.pack.as_ref().map_or(&[], |p| p.keywords.get_or_init(|| phoenix_core::suggest::keywords(&p.language)))
    }

    pub fn tree(&self) -> Option<&Tree> {
        self.tree.as_ref()
    }

    pub fn highlight(&self, range: Range<usize>) -> Vec<(Range<usize>, phoenix_core::pack::Style)> {
        match (&self.pack, &self.tree) {
            (Some(pack), Some(tree)) => syntax::highlight(pack, tree, &self.text, range),
            _ => Vec::new(),
        }
    }

    pub fn set_head(&mut self, head: Option<String>, cx: &mut Context<Self>) {
        let head: Option<Arc<str>> = head.map(|h| h.replace("\r\n", "\n").into());
        if head != self.head {
            self.head = head;
            self.analyse(Duration::ZERO, cx);
        }
    }

    /// Structure, run marks and change marks, computed off the main thread shortly after typing stops.
    fn analyse(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let (pack, head) = (self.pack.clone(), self.head.clone());
        let wants_brackets = crate::plugins::has("rainbow", cx);
        if pack.is_none() && head.is_none() {
            return;
        }
        self.analysis = cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let Ok((text, tree, version)) = this.update(cx, |b, _| (b.snapshot(), b.tree.clone(), b.version)) else { return };
            let result = cx
                .background_executor()
                .spawn(async move {
                    let tree = tree.or_else(|| syntax::parse(pack.as_ref()?, &text, None));
                    let hunks = head.map(|head| git::diff(&head, &text)).unwrap_or_default();
                    match (&pack, &tree) {
                        (Some(pack), Some(tree)) => {
                            let symbols = syntax::symbols(pack, tree, &text);
                            let runnables = syntax::runnables(pack, tree, &text);
                            let folds = syntax::folds(tree);
                            let brackets = if wants_brackets { syntax::brackets(tree) } else { Vec::new() };
                            (Some(tree.clone()), symbols, runnables, folds, hunks, brackets)
                        }
                        _ => (None, Vec::new(), Vec::new(), Vec::new(), hunks, Vec::new()),
                    }
                })
                .await;
            let _ = this.update(cx, |b, cx| {
                if b.version != version {
                    return;
                }
                let tree;
                (tree, b.symbols, b.runnables, b.folds, b.hunks, b.brackets) = result;
                if b.tree.is_none() {
                    b.tree = tree;
                }
                cx.emit(BufferEvent::Refreshed);
                cx.notify();
            });
        });
    }

    /// Looks for syntax errors once typing pauses: half a word is not a mistake yet.
    fn check_syntax(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let Some(pack) = self.pack.clone() else { return };
        self.checking = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let Ok((text, tree, version, path)) = this.update(cx, |b, _| (b.snapshot(), b.tree.clone(), b.version, b.path.clone())) else { return };
            let work = cx.background_executor().spawn(async move {
                let tree = tree.or_else(|| syntax::parse(&pack, &text, None))?;
                Some(phoenix_core::check::check(&pack, &tree, &text, path.as_deref()))
            });
            let Some(found) = work.await else { return };
            let _ = this.update(cx, |b, cx| {
                if b.version == version && b.syntax != found {
                    b.syntax = found;
                    cx.emit(BufferEvent::Checked);
                }
            });
        });
    }

    pub fn set_diagnostics(&mut self, items: Vec<Diagnostic>, cx: &mut Context<Self>) {
        if self.diagnostics != items {
            self.diagnostics = items;
            cx.emit(BufferEvent::Refreshed);
            cx.notify();
        }
    }

    pub fn diagnostic_at(&self, position: Position) -> Option<&Diagnostic> {
        self.diagnostics
            .iter()
            .filter(|d| d.start <= position && (position < d.end || (d.start == d.end && d.start.line == position.line)))
            .min_by_key(|d| d.severity)
    }

    /// After languages came or went.
    pub fn follow_packs(&mut self, packs: &Registry, cx: &mut Context<Self>) {
        let Some(path) = self.path.clone() else { return };
        self.pack = Some(path.clone()).filter(|_| self.text.len() <= MAX_SYNTAX).and_then(|p| packs.load_for_path(&p));
        self.manifest = packs.for_path(&path);
        self.tree = None;
        self.reparse(None);
        self.analyse(Duration::ZERO, cx);
        self.check_syntax(Duration::ZERO, cx);
        cx.notify();
    }

    pub fn look_again(&mut self, cx: &mut Context<Self>) {
        self.analyse(Duration::ZERO, cx);
        cx.notify();
    }

    /// Errors, warnings, and lesser notes such as those of linters.
    pub fn problem_counts(&self) -> (usize, usize, usize) {
        let count = |severity| self.diagnostics.iter().filter(|d| d.severity == severity).count();
        (count(Severity::Error), count(Severity::Warning), count(Severity::Info) + count(Severity::Hint))
    }

    /// Names around a line, outermost first, for breadcrumbs.
    pub fn enclosing_symbols(&self, line: u32) -> Vec<&Symbol> {
        self.symbols.iter().filter(|s| s.line <= line && line <= s.end_line && s.end_line > s.line).collect()
    }
}

/// The smallest set of line replacements that turns `old` into `new`.
pub fn line_edits(old: &str, new: &str) -> Vec<(Range<usize>, String)> {
    let (old_starts, new_starts) = (line_starts(old), line_starts(new));
    let at = |starts: &[usize], line: u32, len: usize| starts.get(line as usize).copied().unwrap_or(len);
    git::diff(old, new)
        .into_iter()
        .map(|hunk| {
            let from = at(&old_starts, hunk.old.start, old.len())..at(&old_starts, hunk.old.end, old.len());
            let to = at(&new_starts, hunk.new.start, new.len())..at(&new_starts, hunk.new.end, new.len());
            (from, new[to].to_string())
        })
        .collect()
}
