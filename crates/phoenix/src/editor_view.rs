//! Draws the editor. Only visible lines are measured and painted, whatever the size of the file.
use crate::assets::{CODE_FONT, UI_FONT};
use crate::buffer::Buffer;
use crate::editor::{Card, Editor, EditorEvent, Mode, Reveal};
use crate::settings::Settings;
use crate::theme::Theme;
use crate::ui::{icon, popup};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use phoenix_core::lsp::{Position, Severity};
use phoenix_plugins::log;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

const STRIPE: f32 = 12.;

/// A line as drawn: tabs widened, inlay hints inserted.
struct Shown {
    text: String,
    /// (source byte, shown byte, is a hint). Offsets between entries advance together.
    map: Vec<(usize, usize, bool)>,
    hints: Vec<Range<usize>>,
}

impl Shown {
    fn new(line: &str, hints: &[(usize, String)], tab: usize) -> Self {
        Self::without(line, hints, tab, &[])
    }

    /// `hidden` are stretches that are there but not shown, such as colour codes.
    fn without(line: &str, hints: &[(usize, String)], tab: usize, hidden: &[Range<usize>]) -> Self {
        // Very long lines (minified files) are cut; nobody reads past this.
        let line = &line[..phoenix_core::lsp::floor_boundary(line, 4000)];
        if hints.is_empty() && hidden.is_empty() && !line.contains('\t') {
            return Self { text: line.to_string(), map: Vec::new(), hints: Vec::new() };
        }
        let (mut text, mut map, mut ranges) = (String::with_capacity(line.len() + 16), Vec::new(), Vec::new());
        let mut hints = hints.iter().peekable();
        let mut column = 0;
        for (i, c) in line.char_indices().chain([(line.len(), '\0')]) {
            while let Some((_, label)) = hints.next_if(|(at, _)| *at <= i) {
                let start = text.len();
                text.push_str(label);
                column += label.chars().count();
                ranges.push(start..text.len());
                map.push((i, text.len(), true));
            }
            if let Some(range) = hidden.iter().find(|r| r.contains(&i)) {
                if i + c.len_utf8() >= range.end {
                    map.push((range.end, text.len(), false));
                }
                continue;
            }
            match c {
                '\0' if i == line.len() => {}
                '\t' => {
                    let width = tab - column % tab;
                    text.extend(std::iter::repeat_n(' ', width));
                    column += width;
                    map.push((i + 1, text.len(), false));
                }
                _ => {
                    text.push(c);
                    column += 1;
                }
            }
        }
        Self { text, map, hints: ranges }
    }

    /// `after` places the offset behind a hint at the same spot instead of before it.
    fn shown(&self, byte: usize, after: bool) -> usize {
        let last = self.map.iter().rev().find(|(source, _, hint)| *source < byte || (*source == byte && (!hint || after)));
        // Inside a hidden stretch there is only one place: where it was left out.
        let next = self.map.iter().find(|(source, _, hint)| *source > byte && !hint).map_or(usize::MAX, |n| n.1);
        last.map_or(byte, |(source, shown, _)| shown + byte - source).min(next).min(self.text.len())
    }

    fn source(&self, shown: usize, len: usize) -> usize {
        let at = self.map.partition_point(|(_, s, _)| *s <= shown);
        let limit = self.map.get(at).map_or(len, |(source, _, _)| *source);
        let byte = if at == 0 { shown } else { self.map[at - 1].0 + shown - self.map[at - 1].1 };
        byte.min(limit).min(len)
    }
}

/// Codes are looked for in every visible line, so not in files that are one endless line.
fn text_size_ok(buffer: &Buffer) -> bool {
    buffer.len() / buffer.line_count().max(1) < 4000
}

/// The user's colours for brackets, or six of the theme that are told apart easily.
fn rainbow(own: &[String], theme: &Theme) -> Vec<Hsla> {
    let own: Vec<Hsla> = own.iter().filter(|c| c.trim_start_matches('#').len() == 6).map(|c| crate::theme::hex(c)).collect();
    if own.is_empty() { [3, 5, 4, 2, 6].iter().map(|i| theme.ansi[*i]).collect() } else { own }
}

struct Row {
    line: u32,
    shown: Shown,
    shaped: ShapedLine,
    /// Colour codes gave parts of it a background.
    backed: bool,
}

pub struct Layout {
    pub bounds: Bounds<Pixels>,
    pub text_left: Pixels,
    pub line_height: Pixels,
    pub char_width: Pixels,
    pub tab: usize,
    pub rows_visible: usize,
    first_row: usize,
    scroll: Point<f32>,
    rows: Vec<Row>,
}

impl Layout {
    fn row_top(&self, row: usize) -> Pixels {
        self.bounds.top() + self.line_height * row as f32 - px(self.scroll.y)
    }

    fn x(&self, row: &Row, byte: usize, after: bool) -> Pixels {
        self.text_left - px(self.scroll.x) + row.shaped.x_for_index(row.shown.shown(byte, after))
    }

    pub fn offset_at(&self, position: Point<Pixels>, editor: &Editor, buffer: &Buffer) -> usize {
        let last = editor.row_of(buffer.line_count() as u32 - 1);
        let y = f32::from(position.y - self.bounds.top()) + self.scroll.y;
        let row = ((y / f32::from(self.line_height)).floor().max(0.) as usize).min(last);
        let line = editor.line_at(row);
        let range = buffer.line_range(line as usize);
        match row.checked_sub(self.first_row).and_then(|i| self.rows.get(i)) {
            Some(row) => {
                let index = row.shaped.closest_index_for_x(position.x - self.text_left + px(self.scroll.x));
                let byte = row.shown.source(index, range.len());
                range.start + phoenix_core::lsp::floor_boundary(&buffer.text()[range], byte)
            }
            None => range.end,
        }
    }

    /// Window position of an offset, if its line is on screen.
    pub fn point(&self, offset: usize, editor: &Editor, buffer: &Buffer) -> Option<Point<Pixels>> {
        let line = buffer.line_of(offset);
        let row = editor.row_of(line as u32);
        let drawn = self.rows.get(row.checked_sub(self.first_row)?)?;
        // The caret stands before the grey text, not after it.
        let after = editor.ghost.as_ref().is_none_or(|g| g.0 != offset);
        Some(point(self.x(drawn, offset - buffer.line_range(line).start, after), self.row_top(row)))
    }
}

pub struct EditorElement {
    editor: Entity<Editor>,
}

pub struct Prepared {
    layout: Rc<Layout>,
    text_box: Hitbox,
    gutter: Hitbox,
    stripe: Hitbox,
    content_height: f32,
    /// Headers of the blocks that begin above the window, outermost first: (line, its text).
    sticky: Vec<(u32, ShapedLine)>,
}


fn code_font() -> Font {
    Font { features: FontFeatures::disable_ligatures(), ..font(CODE_FONT) }
}

impl Element for EditorElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepared;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = if self.editor.read(cx).mode == Mode::Line { px(20.).into() } else { relative(1.).into() };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) -> Prepared {
        let settings = Settings::of(cx).clone();
        let theme = Theme::of(cx).clone();
        let mode = self.editor.read(cx).mode;
        let code = mode == Mode::Code;
        let font_size = px(if code { settings.font_size } else { 13. });
        let line_height = if code { (font_size * settings.line_height).round() } else { px(20.) };
        let base = if code { code_font() } else { font(UI_FONT) };
        let probe = TextRun { len: 1, font: base.clone(), color: theme.text, background_color: None, underline: None, strikethrough: None };
        let char_width = window.text_system().shape_line("0".into(), font_size, &[probe.clone()], None).width;

        // Settle scrolling first, so this frame is already right.
        let entity = self.editor.clone();
        let rows_visible = (bounds.size.height / line_height).ceil() as usize;
        let (first_row, scroll, content_height, gutter_width) = entity.update(cx, |editor, cx| {
            let buffer = editor.buffer.read(cx);
            let lines = buffer.line_count();
            let digits = lines.to_string().len().max(3) as f32;
            let gutter = if code { px(14.) + char_width * digits + px(40.) } else { px(0.) };
            let blame = if editor.blame.is_some() && code { px(170.) } else { px(0.) };
            let gutter = gutter + blame;
            let rows = editor.row_of(lines as u32 - 1) + 1;
            let (lh, height) = (f32::from(line_height), f32::from(bounds.size.height));
            let content = rows as f32 * lh;
            // Code can scroll until only its last lines are left.
            let limit = if code { (content - lh * 4.).max(0.) } else { (content - height).max(0.) };
            // A panel that opens below must not hide the line being worked on.
            if let Some(old) = &editor.layout
                && old.bounds.size.height > bounds.size.height
                && old.point(editor.head(), editor, buffer).is_some_and(|p| p.y < old.bounds.bottom())
            {
                editor.reveal = editor.reveal.or(Some(Reveal::Fit));
            }
            if let Some(reveal) = editor.reveal.take() {
                let head = editor.head();
                let line = buffer.line_of(head);
                let top = editor.row_of(line as u32) as f32 * lh;
                let margin = if code { (lh * 3.).min(height / 4.) } else { 0. };
                if reveal == Reveal::Center && (top < editor.scroll.y + margin || top + lh > editor.scroll.y + height - margin) {
                    editor.scroll.y = top - height * 0.35;
                } else if top - margin < editor.scroll.y {
                    editor.scroll.y = top - margin;
                } else if top + lh + margin > editor.scroll.y + height {
                    editor.scroll.y = top + lh + margin - height;
                }
                // Sideways, measured exactly.
                let range = buffer.line_range(line);
                let shown = Shown::new(&buffer.text()[range.clone()], &[], 4);
                let run = TextRun { len: shown.text.len(), ..probe.clone() };
                let shaped = window.text_system().shape_line(shown.text.clone().into(), font_size, &[run], None);
                let x = f32::from(shaped.x_for_index(shown.shown(head - range.start, true)));
                let width = f32::from(bounds.size.width - gutter) - if code { STRIPE + 24. } else { 2. };
                if x < editor.scroll.x {
                    editor.scroll.x = (x - 40.).max(0.);
                } else if x > editor.scroll.x + width {
                    editor.scroll.x = x - width + if code { 40. } else { 0. };
                }
            }
            editor.scroll.y = editor.scroll.y.clamp(0., limit);
            editor.scroll.x = editor.scroll.x.max(0.);
            ((editor.scroll.y / lh) as usize, editor.scroll, content, gutter)
        });

        let editor = self.editor.read(cx);
        let buffer = editor.buffer.read(cx);
        let tab = buffer.manifest.as_ref().map_or(4, |m| m.indent).max(1);
        let total = editor.row_of(buffer.line_count() as u32 - 1) + 1;
        let lines: Vec<u32> = (first_row..(first_row + rows_visible + 1).min(total)).map(|row| editor.line_at(row)).collect();
        let mut rows = Vec::with_capacity(lines.len());
        if let (Some(first), Some(last)) = (lines.first(), lines.last()) {
            let range = buffer.line_range(*first as usize).start..buffer.line_range(*last as usize).end;
            let spans = if code { buffer.highlight(range) } else { Vec::new() };
            let mut next_span = 0;
            let show_hints = settings.inlay_hints;
            let password = false;
            let logs = code && crate::plugins::has("log", cx) && text_size_ok(buffer);
            let named_log = logs && buffer.path.as_ref().and_then(|p| p.file_name()).is_some_and(|n| log::is_log(&n.to_string_lossy()));
            let mut carry = log::Look::default();
            if logs && spans.is_empty() {
                // A colour switched on above the window still holds in it.
                for line in lines[0].saturating_sub(200)..lines[0] {
                    let _ = log::line(&buffer.text()[buffer.line_range(line as usize)], &mut carry);
                }
            }
            let depths: Vec<Hsla> = rainbow(&settings.rainbow, &theme);
            for line in lines {
                let range = buffer.line_range(line as usize);
                let source = &buffer.text()[range.clone()];
                let ghost = editor.ghost.as_ref().filter(|g| range.contains(&g.0) || g.0 == range.end).map(|g| (g.0 - range.start, g.1.clone()));
                let mut hints: Vec<(usize, String)> = buffer
                    .hints
                    .iter()
                    .filter(|(p, _)| show_hints && p.line == line)
                    .map(|(p, label)| (p.column as usize, format!("{} ", label.trim())))
                    .collect();
                if let Some(ghost) = &ghost {
                    hints.push(ghost.clone());
                    hints.sort_by_key(|h| h.0);
                }
                let codes = if logs && (source.contains('\x1b') || carry != log::Look::default()) { log::line(source, &mut carry) } else { Default::default() };
                let shown = Shown::without(source, &hints, tab, &codes.hidden);
                debug_assert!(!password);
                let mut painter = Painter::new(&shown.text, theme.text);
                while next_span < spans.len() && spans[next_span].0.end <= range.start {
                    next_span += 1;
                }
                for (span, style) in spans[next_span..].iter().take_while(|(s, _)| s.start < range.end) {
                    let (from, to) = (span.start.max(range.start) - range.start, span.end.min(range.end) - range.start);
                    painter.color(shown.shown(from, true)..shown.shown(to, false), theme.code(*style));
                }
                for mark in buffer.marks.values().flatten().filter(|m| m.line == line) {
                    if let crate::plugins::Drawn::Color(r, style) = &mark.what {
                        painter.color(shown.shown(r.start.min(source.len()), true)..shown.shown(r.end.min(source.len()), false), theme.code(*style));
                    }
                }
                let from = buffer.brackets.partition_point(|b| b.0 < range.start);
                for (at, depth) in buffer.brackets[from..].iter().take_while(|b| b.0 < range.end) {
                    if source.as_bytes().get(at - range.start).is_some_and(|b| b"()[]{}".contains(b)) {
                        let place = shown.shown(at - range.start, true);
                        painter.color(place..place + 1, depth.map_or(theme.error, |d| depths[d as usize % depths.len()]));
                    }
                }
                for (r, look) in &codes.looks {
                    let r = shown.shown(r.start, true)..shown.shown(r.end, false);
                    let color = |c: log::Color| match c { log::Color::Named(n) => theme.ansi[n as usize % 16], log::Color::Exact(r, g, b) => rgb((r as u32) << 16 | (g as u32) << 8 | b as u32).into() };
                    let front = look.front.map_or(theme.text, color);
                    painter.color(r.clone(), if look.faint { front.opacity(0.65) } else { front });
                    if look.underline { painter.underline(r.clone(), front) }
                    if let Some(back) = look.back { painter.backs.push((r, color(back))) }
                }
                if named_log && codes.looks.is_empty() {
                    for (r, part) in log::parts(source) {
                        painter.color(shown.shown(r.start, true)..shown.shown(r.end, false), match part { log::Part::Error => theme.error, log::Part::Warning => theme.warning, log::Part::Info => theme.added, log::Part::Quiet => theme.faint });
                    }
                }
                for hint in &shown.hints {
                    if ghost.as_ref().is_some_and(|g| shown.text[hint.clone()] == g.1) {
                        painter.color(hint.clone(), theme.faint);
                        continue;
                    }
                    painter.hint(hint.start..hint.end.saturating_sub(1).max(hint.start), theme.faint);
                }
                for d in buffer.diagnostics.iter().filter(|d| d.start.line <= line && line <= d.end.line) {
                    let from = if d.start.line == line { d.start.column as usize } else { source.len() - source.trim_start().len() };
                    let mut to = if d.end.line == line { d.end.column as usize } else { source.len() };
                    if to <= from {
                        to = (from + 1).min(source.len());
                    }
                    let marked = shown.shown(from.min(source.len()), true)..shown.shown(to.min(source.len()), false);
                    if d.unused {
                        painter.color(marked, theme.faint);
                    } else {
                        painter.wave(marked, theme.severity(d.severity));
                    }
                }
                if let Some(marked) = &editor.marked {
                    let (from, to) = (marked.start.max(range.start), marked.end.min(range.end));
                    if from < to {
                        painter.underline(shown.shown(from - range.start, true)..shown.shown(to - range.start, false), theme.text);
                    }
                }
                let runs = painter.runs(&base);
                let shaped = window.text_system().shape_line(shown.text.clone().into(), font_size, &runs, None);
                rows.push(Row { line, shown, shaped, backed: codes.looks.iter().any(|l| l.1.back.is_some()) });
            }
        }
        let text_left = bounds.left() + gutter_width;
        let mut sticky = Vec::new();
        if code && rows_visible > 12 && rows.len() > 6 {
            // The lines they cover are not visible either, so look again below them until nothing changes.
            let mut headers: Vec<u32> = Vec::new();
            loop {
                let line = rows[headers.len()].line;
                let next: Vec<u32> = buffer.enclosing_symbols(line).iter().map(|s| s.line).filter(|l| *l < line).take(3).collect();
                if next.len() <= headers.len() {
                    break;
                }
                headers = next;
            }
            for line in headers {
                let range = buffer.line_range(line as usize);
                let shown = Shown::new(&buffer.text()[range.clone()], &[], tab);
                let mut painter = Painter::new(&shown.text, theme.text);
                for (span, style) in buffer.highlight(range.clone()) {
                    let (from, to) = (span.start.max(range.start), span.end.min(range.end));
                    if from < to {
                        painter.color(shown.shown(from - range.start, true)..shown.shown(to - range.start, false), theme.code(style));
                    }
                }
                let runs = painter.runs(&base);
                sticky.push((line, window.text_system().shape_line(shown.text.clone().into(), font_size, &runs, None)));
            }
        }
        let layout = Rc::new(Layout { bounds, text_left, line_height, char_width, tab, rows_visible, first_row, scroll, rows });
        let gutter_box = Bounds::from_corners(bounds.origin, point(text_left, bounds.bottom()));
        let stripe_box = Bounds::from_corners(point(bounds.right() - px(STRIPE), bounds.top()), bounds.bottom_right());
        let text_box = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let gutter = window.insert_hitbox(gutter_box, HitboxBehavior::Normal);
        let stripe = window.insert_hitbox(if code { stripe_box } else { Bounds::default() }, HitboxBehavior::Normal);
        let kept = layout.clone();
        self.editor.update(cx, |editor, _| editor.layout = Some(kept));
        Prepared { layout, text_box, gutter, stripe, content_height, sticky }
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), prepared: &mut Prepared, window: &mut Window, cx: &mut App) {
        let theme = Theme::of(cx).clone();
        let layout = prepared.layout.clone();
        let focus = self.editor.read(cx).focus.clone();
        let focused = focus.is_focused(window);
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.editor.clone()), cx);
        window.set_cursor_style(CursorStyle::IBeam, &prepared.text_box);
        window.set_cursor_style(CursorStyle::PointingHand, &prepared.gutter);
        window.set_cursor_style(CursorStyle::Arrow, &prepared.stripe);
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            self.paint_back(&layout, focused, &theme, window, cx);
            let text_area = Bounds::from_corners(point(layout.text_left - px(3.), bounds.top()), bounds.bottom_right());
            window.with_content_mask(Some(ContentMask { bounds: text_area }), |window| {
                for (i, row) in layout.rows.iter().enumerate() {
                    let origin = point(layout.text_left - px(layout.scroll.x), layout.row_top(layout.first_row + i));
                    if row.backed {
                        let _ = row.shaped.paint_background(origin, layout.line_height, TextAlign::Left, None, window, cx);
                    }
                    let _ = row.shaped.paint(origin, layout.line_height, TextAlign::Left, None, window, cx);
                }
                self.paint_notes(&layout, window, cx);
                self.paint_carets(&layout, focused, &theme, window, cx);
            });
            if self.editor.read(cx).mode == Mode::Code {
                self.paint_gutter(&layout, &theme, window, cx);
                self.paint_sticky(&layout, &prepared.sticky, &theme, window, cx);
                self.paint_stripe(&layout, prepared.content_height, &theme, window, cx);
            }
        });
        self.listen(prepared, window);
    }
}

impl EditorElement {
    /// Values and costs, a little after the end of their line.
    fn paint_notes(&self, layout: &Layout, window: &mut Window, cx: &mut App) {
        let editor = self.editor.read(cx);
        let buffer = editor.buffer.read(cx);
        let faint = Theme::of(cx).faint;
        let quiet = editor.selections.len() == 1 && editor.selections[0].is_empty();
        let marked: Vec<(u32, &String)> = buffer.marks.values().flatten().filter_map(|m| if let crate::plugins::Drawn::Note(t) = &m.what { Some((m.line, t)) } else { None }).collect();
        let whisper = editor.whisper.as_ref().filter(|w| editor.ghost.is_none() && !w.1.is_empty() && quiet && editor.notes.is_empty());
        if editor.notes.is_empty() && marked.is_empty() && whisper.is_none() {
            return;
        }
        let size = px(Settings::of(cx).font_size - 1.);
        let mut work = Vec::new();
        for (i, row) in layout.rows.iter().enumerate() {
            let mut x = layout.text_left - px(layout.scroll.x) + row.shaped.width + layout.char_width * 3.;
            let more = marked.iter().filter(|m| m.0 == row.line).map(|m| (m.1.clone(), faint)).chain(whisper.filter(|w| w.0 == row.line).map(|w| (w.1.clone(), faint)));
            let more: Vec<(String, Hsla)> = more.collect();
            for (text, color) in editor.notes.get(&row.line).into_iter().flatten().chain(&more) {
                let run = TextRun { len: text.len(), font: Font { style: FontStyle::Italic, ..code_font() }, color: *color, background_color: None, underline: None, strikethrough: None };
                let shaped = window.text_system().shape_line(text.clone().into(), size, &[run], None);
                let width = shaped.width;
                work.push((shaped, point(x, layout.row_top(layout.first_row + i))));
                x += width + layout.char_width * 3.;
            }
        }
        for (shaped, at) in work {
            let _ = shaped.paint(at, layout.line_height, TextAlign::Left, None, window, cx);
        }
    }

    /// Everything behind the text.
    fn paint_back(&self, layout: &Layout, focused: bool, theme: &Theme, window: &mut Window, cx: &mut App) {
        let editor = self.editor.read(cx);
        let buffer = editor.buffer.read(cx);
        let code = editor.mode == Mode::Code;
        let right = layout.bounds.right();
        let band = |window: &mut Window, row: usize, color: Hsla| {
            let top = layout.row_top(row);
            window.paint_quad(fill(Bounds::from_corners(point(layout.bounds.left(), top), point(right, top + layout.line_height)), color));
        };
        if code {
            if let [selection] = editor.selections[..]
                && selection.is_empty()
            {
                band(window, editor.row_of(buffer.line_of(selection.head) as u32), theme.caret_row);
            }
            for (lines, color, current) in &editor.bands {
                let (top, bottom) = (layout.row_top(lines.start as usize), layout.row_top(lines.end as usize));
                if bottom < layout.bounds.top() || top > layout.bounds.bottom() {
                    continue;
                }
                let edge = |window: &mut Window, y: Pixels, height: f32, color: Hsla| {
                    window.paint_quad(fill(Bounds::from_corners(point(layout.bounds.left(), y), point(right, y + px(height))), color));
                };
                if lines.is_empty() {
                    edge(window, top, 2., color.opacity(0.7));
                } else {
                    edge(window, top, f32::from(bottom - top), color.opacity(0.13));
                }
                if *current {
                    edge(window, top, 1., color.opacity(0.6));
                    edge(window, bottom - px(1.), 1., color.opacity(0.6));
                }
            }
            if let Some(line) = editor.paused_line {
                band(window, editor.row_of(line), theme.paused_bg);
            }
            self.paint_guides(layout, buffer, theme, window);
        }
        let mut mark = |ranges: &[Range<usize>], color: Hsla, border: Option<Hsla>, whole_lines: bool| {
            for (i, row) in layout.rows.iter().enumerate() {
                let line = buffer.line_range(row.line as usize);
                let first = ranges.partition_point(|r| r.end < line.start);
                for range in ranges[first..].iter().take_while(|r| r.start <= line.end) {
                    let (from, to) = (range.start.max(line.start), range.end.min(line.end));
                    let runs_on = whole_lines && range.end > line.end;
                    if from > to || (from == to && !runs_on) {
                        continue;
                    }
                    let left = layout.x(row, from - line.start, true);
                    let mut end = layout.x(row, to - line.start, false).max(left);
                    if runs_on {
                        end += layout.char_width * 0.6;
                    }
                    let top = layout.row_top(layout.first_row + i);
                    let quad_bounds = Bounds::from_corners(point(left, top), point(end, top + layout.line_height));
                    if border.is_some() || !whole_lines {
                        let inner = Bounds::from_corners(point(left - px(1.), top + px(2.)), point(end + px(1.), top + layout.line_height - px(2.)));
                        window.paint_quad(quad(inner, px(3.), color, px(border.map_or(0., |_| 1.)), border.unwrap_or(color), BorderStyle::Solid));
                    } else {
                        window.paint_quad(fill(quad_bounds, color));
                    }
                }
            }
        };
        mark(&editor.occurrences, theme.occurrence, None, false);
        mark(&editor.matches, theme.warning.opacity(0.28), None, false);
        if let Some((a, b)) = editor.brace_pair(cx) {
            let mut pair = [a..a + 1, b..b + 1];
            pair.sort_by_key(|r| r.start);
            mark(&pair, theme.occurrence, Some(theme.faint), false);
        }
        let mut selected: Vec<Range<usize>> = editor.selections.iter().filter(|s| !s.is_empty()).map(|s| s.range()).collect();
        selected.sort_by_key(|r| r.start);
        let color = if focused { theme.selection } else { theme.selection.opacity(0.55) };
        mark(&selected, color, None, true);
        // What a closed fold hides.
        for (i, row) in layout.rows.iter().enumerate() {
            if editor.folded.iter().any(|f| f.0 == row.line) {
                let left = layout.text_left - px(layout.scroll.x) + row.shaped.width + px(4.);
                let top = layout.row_top(layout.first_row + i);
                let pill = Bounds::new(point(left, top + px(3.)), size(px(22.), layout.line_height - px(6.)));
                window.paint_quad(quad(pill, px(5.), theme.selected, px(0.), theme.selected, BorderStyle::Solid));
                for dot in 0..3 {
                    let at = point(left + px(6. + dot as f32 * 4.5), pill.center().y - px(0.75));
                    window.paint_quad(fill(Bounds::new(at, size(px(1.8), px(1.8))), theme.accent));
                }
            }
        }
        if !code && buffer.len() == 0 && !editor.placeholder.is_empty() {
            let text = editor.placeholder.clone();
            let run = TextRun { len: text.len(), font: font(UI_FONT), color: theme.faint, background_color: None, underline: None, strikethrough: None };
            let shaped = window.text_system().shape_line(text, px(13.), &[run], None);
            let _ = shaped.paint(layout.bounds.origin, layout.line_height, TextAlign::Left, None, window, cx);
        }
    }

    fn paint_guides(&self, layout: &Layout, buffer: &Buffer, theme: &Theme, window: &mut Window) {
        let mut previous = 0;
        for (i, row) in layout.rows.iter().enumerate() {
            let text = &row.shown.text;
            let depth = if text.trim().is_empty() { previous } else { text.len() - text.trim_start().len() };
            previous = depth;
            let _ = buffer;
            let top = layout.row_top(layout.first_row + i);
            for level in (layout.tab..depth).step_by(layout.tab) {
                let x = layout.text_left - px(layout.scroll.x) + layout.char_width * level as f32;
                if x > layout.text_left {
                    window.paint_quad(fill(Bounds::new(point(x, top), size(px(1.), layout.line_height)), theme.guide));
                }
            }
        }
    }

    fn paint_carets(&self, layout: &Layout, focused: bool, theme: &Theme, window: &mut Window, cx: &mut App) {
        let editor = self.editor.read(cx);
        if !focused || !editor.blink_on {
            return;
        }
        let buffer = editor.buffer.read(cx);
        if let Some(at) = crate::vim::block(editor, self.editor.entity_id(), cx).map(|at| at.min(buffer.len())).filter(|at| buffer.text().is_char_boundary(*at)) {
            if let Some(from) = layout.point(at, editor, buffer) {
                let next = buffer.text()[at..].chars().next().filter(|c| *c != '\n').and_then(|c| layout.point(at + c.len_utf8(), editor, buffer)).filter(|n| n.y == from.y);
                let wide = next.map_or(layout.char_width, |n| n.x - from.x).max(layout.char_width * 0.6);
                window.paint_quad(fill(Bounds::new(from, size(wide, layout.line_height)), theme.accent.opacity(0.45)));
            }
            return;
        }
        for selection in &editor.selections {
            if let Some(at) = layout.point(selection.head, editor, buffer) {
                let caret = Bounds::new(point(at.x - px(0.5), at.y + px(1.)), size(px(2.), layout.line_height - px(2.)));
                window.paint_quad(fill(caret, if theme.dark { theme.text } else { theme.accent }));
            }
        }
    }

    fn paint_gutter(&self, layout: &Layout, theme: &Theme, window: &mut Window, cx: &mut App) {
        let editor = self.editor.read(cx);
        let buffer = editor.buffer.read(cx);
        let breakpoints = match (&editor.project, &buffer.path) {
            (Some(project), Some(path)) => project.upgrade().map(|p| p.read(cx).breakpoints_in(path)).unwrap_or_default(),
            _ => Default::default(),
        };
        let muted = editor.project.as_ref().and_then(|p| p.upgrade()).is_some_and(|p| p.read(cx).muted);
        let marks = match (&editor.project, &buffer.path) {
            (Some(project), Some(path)) => project.upgrade().and_then(|p| p.read(cx).bookmarks.get(path).cloned()).unwrap_or_default(),
            _ => Default::default(),
        };
        let current = buffer.line_of(editor.head()) as u32;
        let size_px = px(Settings::of(cx).font_size - 1.);
        let blame = editor.blame.as_ref();
        let numbers_right = layout.text_left - px(40.);
        let mut work: Vec<(ShapedLine, Point<Pixels>)> = Vec::new();
        for (i, row) in layout.rows.iter().enumerate() {
            let top = layout.row_top(layout.first_row + i);
            if let Some(blame) = blame.and_then(|b| b.get(row.line as usize)) {
                let same = i > 0 && editor.blame.as_ref().and_then(|b| b.get(row.line as usize - 1)).is_some_and(|b| b.hash == blame.hash);
                if !same {
                    let name: String = blame.author.chars().take(14).collect();
                    let text: SharedString = format!("{}  {name}", blame.when).into();
                    let run = TextRun { len: text.len(), font: font(UI_FONT), color: theme.muted, background_color: None, underline: None, strikethrough: None };
                    work.push((window.text_system().shape_line(text, px(11.), &[run], None), point(layout.bounds.left() + px(10.), top)));
                }
            }
            if marks.contains(&row.line) {
                // A ribbon at the edge, where neither numbers nor breakpoints are.
                let ribbon = Bounds::new(point(layout.bounds.left() + px(6.), top + (layout.line_height - px(12.)) / 2.), size(px(6.), px(12.)));
                window.paint_quad(quad(ribbon, Corners { top_left: px(1.5), top_right: px(1.5), bottom_left: px(3.), bottom_right: px(3.) }, theme.accent, px(0.), theme.accent, BorderStyle::Solid));
            }
            let breakpoint = breakpoints.get(&row.line);
            let set = breakpoint.is_some_and(|b| b.on && !muted);
            if let Some(ran) = editor.coverage.get(&row.line) {
                let color = if *ran > 0 { theme.added } else { theme.error };
                window.paint_quad(fill(Bounds::new(point(layout.bounds.left(), top), size(px(3.), layout.line_height)), color.opacity(0.75)));
            }
            if let Some(b) = breakpoint {
                let width = px(9.) + layout.char_width * (row.line + 1).to_string().len().max(2) as f32;
                let pill = Bounds::new(point(numbers_right - width + px(4.), top + px(2.)), size(width + px(2.), layout.line_height - px(4.)));
                // Hollow when off, amber when it waits for something.
                let color = if b.is_plain() { theme.error } else { theme.warning };
                window.paint_quad(quad(pill, px(5.), if set { color } else { gpui::transparent_black() }, px(if set { 0. } else { 1. }), color, BorderStyle::Solid));
            }
            let color = if set { gpui::white() } else if row.line == current { theme.text } else { theme.faint };
            let text: SharedString = (row.line + 1).to_string().into();
            let run = TextRun { len: text.len(), font: code_font(), color, background_color: None, underline: None, strikethrough: None };
            let shaped = window.text_system().shape_line(text, size_px, &[run], None);
            let at = point(numbers_right - shaped.width, top);
            work.push((shaped, at));
            let by_plugin = buffer.marks.values().flatten().any(|m| m.line == row.line && matches!(m.what, crate::plugins::Drawn::Run(..)));
            if by_plugin {
                let at = Bounds::new(point(numbers_right + px(6.), top + (layout.line_height - px(14.)) / 2.), size(px(14.), px(14.)));
                let _ = window.paint_svg(at, "icons/play-fill.svg".into(), None, TransformationMatrix::unit(), theme.added, cx);
            }
            let editor = self.editor.read(cx);
            let buffer = editor.buffer.read(cx);
            if let Some(runnable) = buffer.runnables.iter().find(|r| r.line == row.line) {
                let at = Bounds::new(point(numbers_right + px(6.), top + (layout.line_height - px(14.)) / 2.), size(px(14.), px(14.)));
                let _ = runnable;
                let _ = window.paint_svg(at, "icons/play-fill.svg".into(), None, TransformationMatrix::unit(), theme.added, cx);
            }
            let folded = editor.folded.iter().any(|f| f.0 == row.line);
            let editor = self.editor.read(cx);
            let buffer = editor.buffer.read(cx);
            let foldable = editor.hover_line.is_some() && buffer.folds.iter().any(|f| f.0 == row.line);
            if folded || foldable {
                let at = Bounds::new(point(layout.text_left - px(18.), top + (layout.line_height - px(12.)) / 2.), size(px(12.), px(12.)));
                let name = if folded { "icons/right.svg" } else { "icons/down.svg" };
                let _ = window.paint_svg(at, name.into(), None, TransformationMatrix::unit(), theme.muted, cx);
            }
        }
        for (shaped, at) in work {
            let _ = shaped.paint(at, layout.line_height, TextAlign::Left, None, window, cx);
        }
        // Lines that differ from the last commit.
        let editor = self.editor.read(cx);
        let buffer = editor.buffer.read(cx);
        let x = layout.text_left - px(5.);
        for hunk in &buffer.hunks {
            let (first, last) = (editor.row_of(hunk.new.start.min(buffer.line_count() as u32 - 1)), editor.row_of(hunk.new.end.min(buffer.line_count() as u32 - 1)));
            if last < layout.first_row || first > layout.first_row + layout.rows.len() {
                continue;
            }
            if hunk.new.is_empty() {
                let y = layout.row_top(first);
                window.paint_quad(quad(Bounds::new(point(x - px(2.), y - px(3.)), size(px(6.), px(6.))), px(3.), theme.removed, px(0.), theme.removed, BorderStyle::Solid));
            } else {
                let color = if hunk.old.is_empty() { theme.added } else { theme.changed };
                let bottom = if hunk.new.end as usize >= buffer.line_count() { layout.row_top(last + 1) } else { layout.row_top(last) };
                let bar = Bounds::from_corners(point(x, layout.row_top(first) + px(1.)), point(x + px(3.), bottom - px(1.)));
                window.paint_quad(quad(bar, px(1.5), color, px(0.), color, BorderStyle::Solid));
            }
        }
    }

    /// The scrollbar, carrying marks for problems and changes across the whole file.
    fn paint_sticky(&self, layout: &Layout, sticky: &[(u32, ShapedLine)], theme: &Theme, window: &mut Window, cx: &mut App) {
        if sticky.is_empty() {
            return;
        }
        let bounds = layout.bounds;
        let height = layout.line_height * sticky.len() as f32;
        window.paint_quad(fill(Bounds::new(bounds.origin, size(bounds.size.width, height + px(2.))), theme.editor));
        window.paint_quad(fill(Bounds::new(point(bounds.left(), bounds.top() + height + px(2.)), size(bounds.size.width, px(1.))), theme.border));
        let small = px(Settings::of(cx).font_size - 1.);
        for (i, (line, text)) in sticky.iter().enumerate() {
            let top = bounds.top() + layout.line_height * i as f32;
            let number: SharedString = (line + 1).to_string().into();
            let run = TextRun { len: number.len(), font: code_font(), color: theme.faint, background_color: None, underline: None, strikethrough: None };
            let number = window.text_system().shape_line(number, small, &[run], None);
            let _ = number.paint(point(layout.text_left - px(40.) - number.width, top), layout.line_height, TextAlign::Left, None, window, cx);
            let _ = text.paint(point(layout.text_left, top), layout.line_height, TextAlign::Left, None, window, cx);
        }
    }

    fn paint_stripe(&self, layout: &Layout, content: f32, theme: &Theme, window: &mut Window, cx: &mut App) {
        let editor = self.editor.read(cx);
        let buffer = editor.buffer.read(cx);
        let bounds = layout.bounds;
        let height = f32::from(bounds.size.height);
        let lh = f32::from(layout.line_height);
        let span = (content + height - lh * 4.).max(height);
        let left = bounds.right() - px(STRIPE);
        if content > height {
            let thumb = Bounds::new(
                point(left + px(3.), bounds.top() + px(layout.scroll.y / span * height)),
                size(px(6.), px((height / span * height).max(28.))),
            );
            let color = theme.muted.opacity(0.28);
            window.paint_quad(quad(thumb, px(3.), color, px(0.), color, BorderStyle::Solid));
        }
        let scale = if content > height { height / span } else { 1. };
        let y = |line: u32| bounds.top() + px(editor.row_of(line.min(buffer.line_count() as u32 - 1)) as f32 * lh * scale);
        for hunk in &buffer.hunks {
            let color = if hunk.new.is_empty() { theme.removed } else if hunk.old.is_empty() { theme.added } else { theme.changed };
            let mark = Bounds::from_corners(point(left + px(9.5), y(hunk.new.start)), point(left + px(11.5), y(hunk.new.end).max(y(hunk.new.start) + px(2.))));
            window.paint_quad(fill(mark, color.opacity(0.7)));
        }
        for d in buffer.diagnostics.iter().filter(|d| d.severity <= Severity::Warning) {
            let mark = Bounds::new(point(left + px(2.), y(d.start.line) + px(lh * scale / 2. - 1.)), size(px(8.), px(2.)));
            window.paint_quad(quad(mark, px(1.), theme.severity(d.severity), px(0.), theme.error, BorderStyle::Solid));
        }
    }

    fn listen(&self, prepared: &Prepared, window: &mut Window) {
        let (editor, layout) = (self.editor.clone(), prepared.layout.clone());
        let (text_box, gutter, stripe) = (prepared.text_box.clone(), prepared.gutter.clone(), prepared.stripe.clone());
        let content = prepared.content_height;
        let headers: Vec<u32> = prepared.sticky.iter().map(|s| s.0).collect();
        let scroll_to = {
            let (editor, layout) = (editor.clone(), layout.clone());
            move |y: Pixels, cx: &mut App| {
                let height = f32::from(layout.bounds.size.height);
                let part = f32::from(y - layout.bounds.top()) / height;
                editor.update(cx, |e, cx| {
                    e.scroll.y = part * (content + height) - height / 2.;
                    cx.notify();
                });
            }
        };
        let jump = scroll_to.clone();
        let dragging = Rc::new(std::cell::Cell::new(false));
        window.on_mouse_event({
            let (editor, layout, text_box, gutter, stripe) = (editor.clone(), layout.clone(), text_box.clone(), gutter.clone(), stripe.clone());
            move |event: &MouseDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || !text_box.is_hovered(window) {
                    return;
                }
                if stripe.is_hovered(window) {
                    window.prevent_default();
                    return jump(event.position.y, cx);
                }
                let above = (f32::from(event.position.y - layout.bounds.top()) / f32::from(layout.line_height)) as usize;
                if let Some(line) = headers.get(above).copied() {
                    window.prevent_default();
                    cx.stop_propagation();
                    return editor.update(cx, |e, cx| e.go_to(Position { line, column: 0 }, cx));
                }
                editor.update(cx, |e, cx| {
                    let buffer = e.buffer.read(cx);
                    if e.mode == Mode::Code && gutter.is_hovered(window) {
                        let offset = layout.offset_at(event.position, e, buffer);
                        let line = buffer.line_of(offset) as u32;
                        let x = event.position.x;
                        let runnable = buffer.runnables.iter().any(|r| r.line == line);
                        let plugin_run = buffer.marks.iter().find_map(|(plugin, all)| all.iter().find_map(|m| match &m.what { crate::plugins::Drawn::Run(command, _) if m.line == line => Some((plugin.clone(), command.clone())), _ => None }));
                        let changed = buffer.hunks.iter().any(|h| h.new.contains(&line) || (h.new.is_empty() && h.new.start == line));
                        if x > layout.text_left - px(8.) && changed {
                            cx.emit(EditorEvent::ShowChange);
                        } else if x > layout.text_left - px(20.) {
                            e.toggle_fold_at(line, cx);
                        } else if event.button == MouseButton::Right {
                            cx.emit(EditorEvent::BreakpointMenu(line, event.position));
                        } else if x > layout.text_left - px(38.) && let Some((plugin, command)) = plugin_run {
                            cx.emit(EditorEvent::PluginRun(plugin, command, line));
                        } else if x > layout.text_left - px(38.) && runnable {
                            cx.emit(EditorEvent::RunMenu(line, event.position));
                        } else if event.button == MouseButton::Left {
                            cx.emit(EditorEvent::ToggleBreakpoint(line));
                        }
                    } else if event.button == MouseButton::Left {
                        let offset = layout.offset_at(event.position, e, buffer);
                        e.mouse_down(offset, event, window, cx);
                    }
                });
                window.prevent_default();
                cx.stop_propagation();
            }
        });
        window.on_mouse_event({
            let (editor, layout, text_box) = (editor.clone(), layout.clone(), text_box.clone());
            move |event: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                let selecting = editor.read(cx).is_dragging();
                if selecting && event.pressed_button == Some(MouseButton::Left) {
                    editor.update(cx, |e, cx| {
                        let offset = layout.offset_at(event.position, e, e.buffer.read(cx));
                        e.mouse_drag(offset, cx);
                    });
                    return;
                }
                if stripe.is_hovered(window) && event.pressed_button == Some(MouseButton::Left) {
                    return scroll_to(event.position.y, cx);
                }
                let in_gutter = gutter.is_hovered(window);
                let over = text_box.is_hovered(window);
                if editor.read(cx).mode != Mode::Code {
                    return;
                }
                editor.update(cx, |e, cx| {
                    let line = in_gutter.then_some(0);
                    if e.hover_line != line {
                        e.hover_line = line;
                        cx.notify();
                    }
                    if !over || in_gutter {
                        if !over && matches!(e.card, Some(Card::Doc { .. })) && !in_gutter {
                            // The pointer may be on the card itself, which covers this element.
                            return;
                        }
                        return e.hide_doc(cx);
                    }
                    let buffer = e.buffer.read(cx);
                    let offset = layout.offset_at(event.position, e, buffer);
                    let word = buffer.word_at(offset);
                    let on_text = layout.point(word.end, e, buffer).is_some_and(|p| event.position.x <= p.x + px(2.));
                    let shown = match &e.card {
                        Some(Card::Doc { at, .. }) => Some(buffer.word_at(*at)),
                        _ => None,
                    };
                    if shown.as_ref() == Some(&word) {
                        return;
                    }
                    if word.is_empty() || !on_text {
                        e.hide_doc(cx);
                    } else if dragging.replace(false) || event.pressed_button.is_none() {
                        e.hide_doc(cx);
                        e.show_doc(offset, Duration::from_millis(550), false, cx);
                    }
                });
            }
        });
        window.on_mouse_event({
            let editor = editor.clone();
            move |_: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble && editor.read(cx).is_dragging() {
                    editor.update(cx, |e, _| e.mouse_up());
                }
            }
        });
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || !text_box.should_handle_scroll(window) {
                return;
            }
            let delta = event.delta.pixel_delta(layout.line_height, layout.bounds.size);
            editor.update(cx, |e, cx| {
                if e.mode == Mode::Line {
                    return;
                }
                let widest = layout.rows.iter().map(|r| f32::from(r.shaped.width)).fold(0., f32::max);
                let room = (widest - f32::from(layout.bounds.right() - layout.text_left) + 80.).max(0.);
                e.scroll.y -= f32::from(delta.y);
                e.scroll.x = (e.scroll.x - f32::from(delta.x)).clamp(0., room.max(e.scroll.x.min(room)));
                e.hide_doc(cx);
                cx.notify();
            });
            cx.stop_propagation();
        });
    }
}

/// Collects colours and underlines for a line and turns them into text runs.
struct Painter {
    colors: Vec<Hsla>,
    waves: Vec<Option<UnderlineStyle>>,
    text_len: usize,
    backs: Vec<(Range<usize>, Hsla)>,
    default: Hsla,
}

impl Painter {
    fn new(text: &str, default: Hsla) -> Self {
        Self { colors: vec![default; text.len()], waves: vec![None; text.len()], text_len: text.len(), backs: Vec::new(), default }
    }
    fn color(&mut self, range: Range<usize>, color: Hsla) {
        if range.start < range.end && range.end <= self.text_len {
            self.colors[range].fill(color);
        }
    }
    fn hint(&mut self, range: Range<usize>, color: Hsla) {
        self.color(range.clone(), color);
        self.backs.push((range, color.opacity(0.12)));
    }
    fn wave(&mut self, range: Range<usize>, color: Hsla) {
        if range.start < range.end && range.end <= self.text_len {
            self.waves[range].fill(Some(UnderlineStyle { color: Some(color), thickness: px(1.), wavy: true }));
        }
    }
    fn underline(&mut self, range: Range<usize>, color: Hsla) {
        if range.start < range.end && range.end <= self.text_len {
            self.waves[range].fill(Some(UnderlineStyle { color: Some(color), thickness: px(1.), wavy: false }));
        }
    }
    fn runs(self, font: &Font) -> Vec<TextRun> {
        let mut runs: Vec<TextRun> = Vec::new();
        let back = |i: usize| self.backs.iter().find(|(r, _)| r.contains(&i)).map(|(_, c)| *c);
        for i in 0..self.text_len {
            let (color, underline, background) = (self.colors[i], self.waves[i], back(i));
            match runs.last_mut() {
                Some(run) if run.color == color && run.underline == underline && run.background_color == background => run.len += 1,
                _ => runs.push(TextRun { len: 1, font: font.clone(), color, background_color: background, underline, strikethrough: None }),
            }
        }
        if runs.is_empty() {
            runs.push(TextRun { len: 0, font: font.clone(), color: self.default, background_color: None, underline: None, strikethrough: None });
        }
        runs
    }
}

// ---------------------------------------------------------------- input methods

impl Editor {
    fn from_utf16(&self, offset: usize, cx: &App) -> usize {
        let text = self.buffer.read(cx).text();
        let mut units = 0;
        for (i, c) in text.char_indices() {
            if units >= offset {
                return i;
            }
            units += c.len_utf16();
        }
        text.len()
    }

    fn to_utf16(&self, offset: usize, cx: &App) -> usize {
        self.buffer.read(cx).text()[..offset].encode_utf16().count()
    }

    fn range_from_utf16(&self, range: &Range<usize>, cx: &App) -> Range<usize> {
        self.from_utf16(range.start, cx)..self.from_utf16(range.end, cx)
    }

    fn range_to_utf16(&self, range: &Range<usize>, cx: &App) -> Range<usize> {
        self.to_utf16(range.start, cx)..self.to_utf16(range.end, cx)
    }
}

impl EntityInputHandler for Editor {
    fn text_for_range(&mut self, range: Range<usize>, actual: &mut Option<Range<usize>>, _: &mut Window, cx: &mut Context<Self>) -> Option<String> {
        let range = self.range_from_utf16(&range, cx);
        actual.replace(self.range_to_utf16(&range, cx));
        Some(self.buffer.read(cx).text()[range].to_string())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, cx: &mut Context<Self>) -> Option<UTF16Selection> {
        let selection = *self.selections.last()?;
        Some(UTF16Selection { range: self.range_to_utf16(&selection.range(), cx), reversed: selection.head < selection.anchor })
    }

    fn set_selected_text_range(&mut self, range: Range<usize>, _: &mut Window, cx: &mut Context<Self>) {
        let range = self.range_from_utf16(&range, cx);
        self.select(vec![crate::buffer::Selection { anchor: range.start, head: range.end }], Reveal::Fit, cx);
    }

    fn text_length_utf16(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Option<usize> {
        Some(self.buffer.read(cx).text().encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, cx: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|range| self.range_to_utf16(range, cx))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(&mut self, range: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        let range = range.map(|r| self.range_from_utf16(&r, cx)).or(self.marked.take());
        if let Some(range) = range {
            self.selections = vec![crate::buffer::Selection { anchor: range.start, head: range.end }];
        }
        self.type_text(text, cx);
    }

    fn replace_and_mark_text_in_range(&mut self, range: Option<Range<usize>>, text: &str, selected: Option<Range<usize>>, _: &mut Window, cx: &mut Context<Self>) {
        let range = range.map(|r| self.range_from_utf16(&r, cx)).or(self.marked.take()).unwrap_or_else(|| self.selections.last().unwrap().range());
        let results = self.replace(vec![(range, text.to_string())], true, cx);
        let Some(placed) = results.first().cloned() else { return };
        self.marked = (!text.is_empty()).then(|| placed.clone());
        let caret = match selected {
            Some(selected) => {
                let base = self.to_utf16(placed.start, cx);
                self.from_utf16(base + selected.end, cx)
            }
            None => placed.end,
        };
        self.select(vec![crate::buffer::Selection::caret(caret)], Reveal::Fit, cx);
    }

    fn bounds_for_range(&mut self, range: Range<usize>, _: Bounds<Pixels>, _: &mut Window, cx: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range, cx);
        let layout = self.layout.clone()?;
        let buffer = self.buffer.read(cx);
        let start = layout.point(range.start, self, buffer)?;
        let end = layout.point(range.end, self, buffer).unwrap_or(start);
        Some(Bounds::from_corners(start, point(end.x.max(start.x + px(1.)), start.y + layout.line_height)))
    }

    fn selection_bounds_for_range(&mut self, range: Range<usize>, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range, bounds, window, cx).into_iter().collect()
    }

    fn character_index_for_point(&mut self, at: Point<Pixels>, _: &mut Window, cx: &mut Context<Self>) -> Option<usize> {
        let layout = self.layout.clone()?;
        let offset = layout.offset_at(at, self, self.buffer.read(cx));
        Some(self.to_utf16(offset, cx))
    }
}

// ---------------------------------------------------------------- popups

impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut context = KeyContext::default();
        context.add("Editor");
        context.add(match self.mode {
            Mode::Code => "code",
            Mode::Line => "field",
            Mode::Text => "textbox",
        });
        if self.completion.is_some() {
            context.add("completing");
        }
        let root = div().size_full().key_context(context).track_focus(&self.focus);
        let root = if self.mode == Mode::Line { root.h(px(20.)) } else { root };
        let root = self.register(root, cx).child(EditorElement { editor: cx.entity() });
        let menu = self.render_completion(cx);
        let card = if menu.is_none() { self.render_card(cx) } else { None };
        root.children(menu).children(card)
    }
}

impl Editor {
    fn anchor(&self, offset: usize, cx: &App) -> Option<(Point<Pixels>, Pixels)> {
        let layout = self.layout.as_ref()?;
        let at = layout.point(offset, self, self.buffer.read(cx))?;
        layout.bounds.contains(&at).then_some((at, layout.line_height))
    }

    fn render_completion(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.completion.as_ref()?;
        let (at, line_height) = self.anchor(menu.start, cx)?;
        let (count, scroll) = (menu.shown.len(), menu.scroll.clone());
        let theme = Theme::of(cx).clone();
        let list = uniform_list(
            "completions",
            count,
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let theme = Theme::of(cx).clone();
                let Some(menu) = &this.completion else { return Vec::new() };
                range
                    .filter(|i| *i < menu.shown.len())
                    .map(|i| {
                        let item = menu.item(i);
                        let selected = i == menu.selected;
                        div()
                            .id(i)
                            .h(px(24.))
                            .w_full()
                            .px(px(6.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .rounded(px(5.))
                            .when(selected, |d| d.bg(theme.selected))
                            .child(completion_badge(item.kind, cx))
                            .child(
                                div()
                                    .flex_none()
                                    .max_w(px(300.))
                                    .truncate()
                                    .font_family(CODE_FONT)
                                    .text_size(px(12.5))
                                    .child(crate::ui::matched_text(&item.label, &menu.shown[i].1, cx)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_right()
                                    .font_family(CODE_FONT)
                                    .text_size(px(11.5))
                                    .text_color(theme.muted)
                                    .child(item.detail.replace('\n', " ")),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    if let Some(menu) = &mut this.completion {
                                        menu.selected = i;
                                    }
                                    this.accept_completion(cx);
                                    cx.stop_propagation();
                                }),
                            )
                            .into_any_element()
                    })
                    .collect()
            }),
        ).px(px(6.))
        .track_scroll(&scroll)
        .h(px(24. * count.min(10) as f32));
        let footer = div()
            .h(px(24.))
            .px(px(12.))
            .flex()
            .items_center()
            .border_t_1()
            .border_color(theme.border)
            .text_size(px(11.))
            .text_color(theme.faint)
            .child(if self.ghost.is_some() { "Enter inserts it, Tab takes the grey text" } else { "Enter or Tab to insert" });
        let view = popup(cx).w(px(480.)).pt(px(4.)).flex().flex_col().gap(px(4.)).child(list).child(footer);
        Some(floating(at, line_height, view))
    }

    fn render_card(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (offset, content) = match self.card.as_ref()? {
            Card::Signature { at, label, active } => {
                let theme = Theme::of(cx);
                let range = (!active.is_empty()).then(|| label.find(active.as_str()).map(|i| i..i + active.len())).flatten();
                let style = HighlightStyle { color: Some(theme.accent), font_weight: Some(FontWeight::BOLD), ..Default::default() };
                let text = StyledText::new(label.clone()).with_highlights(range.map(|r| (r, style)));
                (*at, div().font_family(CODE_FONT).text_size(px(12.)).child(text).into_any_element())
            }
            Card::Doc { at, text } => {
                let body = crate::markdown::render(text, cx);
                (*at, div().id("doc").max_h(px(320.)).overflow_y_scroll().child(body).into_any_element())
            }
        };
        let (at, line_height) = self.anchor(offset, cx)?;
        let view = popup(cx).max_w(px(620.)).px(px(14.)).py(px(10.)).text_size(px(13.)).child(content);
        Some(floating(at, line_height, view))
    }
}

/// Puts a popup under a line, or above it near the bottom of the window.
fn floating(at: Point<Pixels>, line_height: Pixels, view: impl IntoElement) -> AnyElement {
    deferred(
        anchored()
            .attach(Bounds::new(at, size(px(1.), line_height)), Anchor::BottomLeft)
            .snap_to_window_with_margin(px(8.))
            .child(div().py(px(3.)).child(view)),
    )
    .with_priority(2)
    .into_any_element()
}

fn completion_badge(kind: u8, cx: &App) -> AnyElement {
    use phoenix_core::syntax::SymbolKind::*;
    let kind = match kind {
        2 | 4 => Method,
        3 => Function,
        5 | 10 => Field,
        6 => Variable,
        7 | 25 => Type,
        8 => Interface,
        9 => Module,
        13 | 20 => Enum,
        21 | 12 => Constant,
        22 => Struct,
        14 => return icon("structure", Theme::of(cx).muted).into_any_element(),
        15 => return icon("bulb", Theme::of(cx).muted).into_any_element(),
        _ => return icon("file", Theme::of(cx).faint).into_any_element(),
    };
    crate::ui::symbol_badge(kind, cx).into_any_element()
}
