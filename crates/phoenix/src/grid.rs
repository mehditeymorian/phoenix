//! A table of values that stays quick at any size: only the cells on screen exist.
//! Query results, table data and CSV files all use it.
use crate::assets::CODE_FONT;
use crate::editor::{Editor, EditorEvent};
use crate::theme::Theme;
use crate::ui::{NoDrag, small_icon};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::rc::Rc;

actions!(grid, [CellLeft, CellRight, GrowLeft, GrowRight, GrowUp, GrowDown, EditCell, CopyCells, SetNull, ClearCell, FirstCell, LastCell]);

pub type Value = Option<String>;

#[derive(Clone, Default)]
pub struct Head {
    pub name: String,
    pub kind: String,
    pub key: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Tabs,
    Csv,
    Json,
    Markdown,
    Insert,
}

pub enum GridEvent {
    /// A header was clicked; the owner sorts.
    Sort(usize),
    /// Right click on the selected cells.
    Menu(Point<Pixels>),
    Moved,
    Changed,
}

#[derive(Clone, Copy)]
struct WidthDrag(usize);

const ROW: f32 = 25.;
const NUMBERS: f32 = 52.;

pub struct Grid {
    pub heads: Vec<Head>,
    pub rows: Rc<Vec<Vec<Value>>>,
    widths: Vec<f32>,
    /// Changed cells of existing rows, by (row, column).
    pub edits: BTreeMap<(usize, usize), Value>,
    /// New rows, shown after the others. None is "let the database decide".
    pub added: Vec<Vec<Option<Value>>>,
    pub removed: BTreeSet<usize>,
    pub editable: bool,
    pub sorted: Option<(usize, bool)>,
    /// Anchor and head of the selection, as (row, column).
    from: (usize, usize),
    to: (usize, usize),
    field: Option<(usize, usize, Entity<Editor>, Subscription)>,
    list: UniformListScrollHandle,
    side: ScrollHandle,
    pub focus: FocusHandle,
}

impl EventEmitter<GridEvent> for Grid {}

impl Focusable for Grid {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Grid {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            heads: Vec::new(),
            rows: Rc::default(),
            widths: Vec::new(),
            edits: BTreeMap::new(),
            added: Vec::new(),
            removed: BTreeSet::new(),
            editable: false,
            sorted: None,
            from: (0, 0),
            to: (0, 0),
            field: None,
            list: UniformListScrollHandle::new(),
            side: ScrollHandle::new(),
            focus: cx.focus_handle(),
        }
    }

    /// Shows new data. Widths and the place are kept when the columns are the same.
    pub fn set(&mut self, heads: Vec<Head>, rows: Vec<Vec<Value>>, cx: &mut Context<Self>) {
        let same = self.heads.len() == heads.len() && self.heads.iter().zip(&heads).all(|(a, b)| a.name == b.name);
        if !same {
            self.widths = (0..heads.len())
                .map(|c| {
                    let head = heads[c].name.chars().count() + 5;
                    let longest = rows.iter().take(200).filter_map(|r| r.get(c)?.as_ref()).map(|v| v.chars().take(60).count()).max().unwrap_or(0);
                    (head.max(longest + 2) as f32 * 7.4 + 12.).clamp(64., 340.)
                })
                .collect();
            (self.from, self.to) = ((0, 0), (0, 0));
            self.side.set_offset(point(px(0.), px(0.)));
            self.sorted = None;
        }
        self.heads = heads;
        self.rows = Rc::new(rows);
        self.revert(cx);
    }

    pub fn revert(&mut self, cx: &mut Context<Self>) {
        self.edits.clear();
        self.added.clear();
        self.removed.clear();
        self.field = None;
        let last = self.count().saturating_sub(1);
        self.from.0 = self.from.0.min(last);
        self.to.0 = self.to.0.min(last);
        cx.emit(GridEvent::Changed);
        cx.notify();
    }

    pub fn is_changed(&self) -> bool {
        !(self.edits.is_empty() && self.added.is_empty() && self.removed.is_empty())
    }

    pub fn count(&self) -> usize {
        self.rows.len() + self.added.len()
    }

    /// The value as shown, with the user's change if there is one.
    pub fn value(&self, row: usize, column: usize) -> Value {
        match row.checked_sub(self.rows.len()) {
            Some(new) => self.added.get(new)?.get(column)?.clone().flatten(),
            None => self.edits.get(&(row, column)).cloned().unwrap_or_else(|| self.rows[row].get(column).cloned().flatten()),
        }
    }

    pub fn cell(&self) -> (usize, usize) {
        self.to
    }

    fn area(&self) -> (Range<usize>, Range<usize>) {
        let span = |a: usize, b: usize| a.min(b)..a.max(b) + 1;
        (span(self.from.0, self.to.0), span(self.from.1, self.to.1))
    }

    pub fn selected_rows(&self) -> Range<usize> {
        let rows = self.area().0;
        rows.start.min(self.count())..rows.end.min(self.count())
    }

    fn select(&mut self, row: usize, column: usize, grow: bool, cx: &mut Context<Self>) {
        if self.heads.is_empty() || self.count() == 0 {
            return;
        }
        self.to = (row.min(self.count() - 1), column.min(self.heads.len() - 1));
        if !grow {
            self.from = self.to;
        }
        self.list.scroll_to_item(self.to.0, ScrollStrategy::Nearest);
        let left: f32 = self.widths[..self.to.1].iter().sum();
        let (width, shown) = (self.widths[self.to.1], f32::from(self.side.bounds().size.width) - NUMBERS);
        let offset = -f32::from(self.side.offset().x);
        if left < offset {
            self.side.set_offset(point(px(-left), px(0.)));
        } else if left + width > offset + shown && shown > 0. {
            self.side.set_offset(point(px(-(left + width - shown).min(left)), px(0.)));
        }
        cx.emit(GridEvent::Moved);
        cx.notify();
    }

    fn step(&mut self, rows: isize, columns: isize, grow: bool, cx: &mut Context<Self>) {
        let move_by = |at: usize, by: isize| (at as isize + by).max(0) as usize;
        self.select(move_by(self.to.0, rows), move_by(self.to.1, columns), grow, cx);
    }

    // ---------------------------------------------------------------- editing

    fn edit(&mut self, start: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let (row, column) = self.to;
        if !self.editable || row >= self.count() || self.removed.contains(&row) {
            return;
        }
        let field = Editor::field("", window, cx);
        let text = start.clone().unwrap_or_else(|| self.value(row, column).unwrap_or_default());
        field.update(cx, |f, cx| {
            f.set_value(&text, cx);
            if start.is_some() {
                f.selections = vec![crate::buffer::Selection::caret(text.len())];
            }
        });
        let subscription = cx.subscribe_in(&field, window, |this, field, event, window, cx| match event {
            EditorEvent::Confirm => {
                let text = field.read(cx).text(cx);
                this.put(Some(text), cx);
                this.field = None;
                window.focus(&this.focus, cx);
                this.step(1, 0, false, cx);
            }
            EditorEvent::Cancelled => {
                this.field = None;
                window.focus(&this.focus, cx);
                cx.notify();
            }
            _ => {}
        });
        let focus = field.read(cx).focus.clone();
        window.focus(&focus, cx);
        self.field = Some((row, column, field, subscription));
        cx.notify();
    }

    /// Changes every selected cell. A cell put back to its old value counts as unchanged.
    fn put(&mut self, value: Value, cx: &mut Context<Self>) {
        let (rows, columns) = match &self.field {
            Some((row, column, ..)) => (*row..*row + 1, *column..*column + 1),
            None => self.area(),
        };
        for row in rows.filter(|r| !self.removed.contains(r)).collect::<Vec<_>>() {
            for column in columns.clone() {
                if let Some(new) = row.checked_sub(self.rows.len()) {
                    if let Some(cell) = self.added.get_mut(new).and_then(|r| r.get_mut(column)) {
                        *cell = Some(value.clone());
                    }
                } else if self.rows[row].get(column).cloned().flatten() == value {
                    self.edits.remove(&(row, column));
                } else {
                    self.edits.insert((row, column), value.clone());
                }
            }
        }
        cx.emit(GridEvent::Changed);
        cx.notify();
    }

    pub fn add_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.added.push(vec![None; self.heads.len()]);
        // Start at the first column the database cannot fill by itself.
        let first = self.heads.iter().position(|h| !h.key).unwrap_or(0);
        self.select(self.count() - 1, first, false, cx);
        window.focus(&self.focus, cx);
        cx.emit(GridEvent::Changed);
    }

    /// Marks the selected rows for deletion, or unmarks them.
    pub fn toggle_removed(&mut self, cx: &mut Context<Self>) {
        let rows: Vec<usize> = self.selected_rows().collect();
        let all = rows.iter().filter(|r| **r < self.rows.len()).all(|r| self.removed.contains(r));
        for row in rows.into_iter().rev() {
            if let Some(new) = row.checked_sub(self.rows.len()) {
                self.added.remove(new);
            } else if all {
                self.removed.remove(&row);
            } else {
                self.removed.insert(row);
                self.edits.retain(|k, _| k.0 != row);
            }
        }
        self.select(self.to.0, self.to.1, false, cx);
        cx.emit(GridEvent::Changed);
        cx.notify();
    }

    // ---------------------------------------------------------------- copying

    /// The selection as text; `whole` takes everything instead.
    pub fn text(&self, format: Format, whole: bool, table: &str) -> String {
        let (rows, columns) = if whole { (0..self.count(), 0..self.heads.len()) } else { self.area() };
        let rows = rows.start..rows.end.min(self.count());
        let columns = columns.start..columns.end.min(self.heads.len());
        let single = rows.len() == 1 && columns.len() == 1;
        let names: Vec<&str> = columns.clone().map(|c| self.heads[c].name.as_str()).collect();
        let cells = |row: usize| columns.clone().map(move |c| self.value(row, c));
        match format {
            Format::Tabs if single => self.value(rows.start, columns.start).unwrap_or_default(),
            Format::Tabs => rows.map(|r| cells(r).map(|v| v.unwrap_or_default().replace(['\t', '\n'], " ")).collect::<Vec<_>>().join("\t")).collect::<Vec<_>>().join("\n"),
            Format::Csv => {
                let quote = |v: &str| if v.contains(['"', ',', '\n', '\r']) { format!("\"{}\"", v.replace('"', "\"\"")) } else { v.to_string() };
                let head = names.iter().map(|n| quote(n)).collect::<Vec<_>>().join(",");
                std::iter::once(head).chain(rows.map(|r| cells(r).map(|v| quote(&v.unwrap_or_default())).collect::<Vec<_>>().join(","))).collect::<Vec<_>>().join("\n") + "\n"
            }
            Format::Json => {
                let value = |v: Value, c: usize| match v {
                    None => serde_json::Value::Null,
                    // Numbers stay numbers when the column is one, and JSON columns stay structured.
                    Some(v) if is_number(&self.heads[c].kind) => serde_json::from_str(&v).unwrap_or(serde_json::Value::String(v)),
                    Some(v) if self.heads[c].kind.starts_with("json") => serde_json::from_str(&v).unwrap_or(serde_json::Value::String(v)),
                    Some(v) => serde_json::Value::String(v),
                };
                let list: Vec<serde_json::Value> = rows.map(|r| serde_json::Value::Object(columns.clone().map(|c| (self.heads[c].name.clone(), value(self.value(r, c), c))).collect())).collect();
                serde_json::to_string_pretty(&list).unwrap_or_default() + "\n"
            }
            Format::Markdown => {
                let line = |cells: Vec<String>| format!("| {} |", cells.join(" | "));
                let mut out = vec![line(names.iter().map(|n| n.to_string()).collect()), line(names.iter().map(|_| "---".to_string()).collect())];
                out.extend(rows.map(|r| line(cells(r).map(|v| v.unwrap_or_default().replace('|', "\\|").replace('\n', " ")).collect())));
                out.join("\n") + "\n"
            }
            Format::Insert => {
                let kind = phoenix_db::Kind::Postgres;
                rows.map(|r| phoenix_db::Edit::Insert(names.iter().map(|n| n.to_string()).zip(cells(r)).collect()).sql(kind, table) + ";\n").collect()
            }
        }
    }

    fn visible(&self) -> Range<usize> {
        let offset = -f32::from(self.side.offset().x);
        let shown = match f32::from(self.side.bounds().size.width) { w if w > 0. => w, _ => 1600. };
        let (mut x, mut first, mut last) = (0., None, self.widths.len());
        for (i, w) in self.widths.iter().enumerate() {
            if first.is_none() && x + w > offset {
                first = Some(i);
            }
            if x > offset + shown {
                last = i;
                break;
            }
            x += w;
        }
        first.unwrap_or(0)..last
    }

    fn render_row(&self, row: usize, shown: Range<usize>, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let (rows, columns) = self.area();
        let removed = self.removed.contains(&row);
        let new = row >= self.rows.len();
        let lead: f32 = self.widths[..shown.start].iter().sum();
        let mark = if removed { Some(theme.removed_bg) } else if new { Some(theme.added_bg) } else { None };
        let cells = shown.map(|c| {
            let value = self.value(row, c);
            let changed = self.edits.contains_key(&(row, c));
            let head = (row, c) == self.to;
            let inside = rows.contains(&row) && columns.contains(&c);
            let field = self.field.as_ref().filter(|f| (f.0, f.1) == (row, c)).map(|f| f.2.clone());
            let base = div()
                .id(("cell", row * 4096 + c))
                .w(px(self.widths[c]))
                .h_full()
                .flex_none()
                .px(px(9.))
                .flex()
                .items_center()
                .border_r_1()
                .border_color(theme.guide)
                .when(changed, |d| d.bg(theme.changed.opacity(0.22)))
                .when(inside, |d| d.bg(theme.selected))
                .when(head && self.count() > 0, |d| d.border_1().border_color(theme.accent));
            if let Some(field) = field {
                return base.bg(theme.editor).child(field).into_any_element();
            }
            let unset = new && self.added.get(row - self.rows.len()).is_some_and(|r| r[c].is_none());
            let content = match value {
                None => div().text_color(theme.faint).child(if unset { "default" } else { "null" }),
                Some(v) => {
                    let end = v.char_indices().nth(120).map_or(v.len(), |(i, _)| i);
                    div().truncate().when(removed, |d| d.line_through().text_color(theme.muted)).child(v[..end].replace(['\n', '\t'], " "))
                }
            };
            base.when(is_number(&self.heads[c].kind), |d| d.justify_end())
                .child(content)
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.field = None;
                    window.focus(&this.focus, cx);
                    this.select(row, c, event.modifiers.shift, cx);
                    if event.click_count == 2 {
                        // Or the grid around it takes the focus back from the field that opens.
                        window.prevent_default();
                        this.edit(None, window, cx);
                    }
                }))
                .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                    if event.pressed_button == Some(MouseButton::Left) && this.to != (row, c) && this.field.is_none() {
                        this.select(row, c, true, cx);
                    }
                }))
                .on_mouse_down(MouseButton::Right, cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    let (rows, columns) = this.area();
                    if !(rows.contains(&row) && columns.contains(&c)) {
                        this.select(row, c, false, cx);
                    }
                    cx.emit(GridEvent::Menu(event.position));
                }))
                .into_any_element()
        });
        let cells: Vec<_> = cells.collect();
        let last = self.heads.len().saturating_sub(1);
        div()
            .h(px(ROW))
            .flex()
            .border_b_1()
            .border_color(theme.guide)
            .when_some(mark, |d, m| d.bg(m))
            .child(
                div()
                    .id(("row", row))
                    .w(px(NUMBERS))
                    .h_full()
                    .flex_none()
                    .pr(px(9.))
                    .flex()
                    .items_center()
                    .justify_end()
                    .text_color(theme.faint)
                    .child(if new { "new".to_string() } else { (row + 1).to_string() })
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        window.focus(&this.focus, cx);
                        let anchor = if event.modifiers.shift { this.from.0 } else { row };
                        this.select(row, last, false, cx);
                        this.from = (anchor, 0);
                        cx.notify();
                    })),
            )
            .child(div().w(px(lead)).flex_none())
            .children(cells)
            .into_any_element()
    }
}

pub fn is_number(kind: &str) -> bool {
    ["int", "serial", "numeric", "decimal", "real", "double", "float", "number"].iter().any(|n| kind.contains(n)) && !kind.contains("point") && !kind.contains("interval")
}

impl Render for Grid {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let total: f32 = self.widths.iter().sum::<f32>() + NUMBERS;
        let shown = self.visible();
        let lead: f32 = self.widths[..shown.start].iter().sum();
        let heads = shown.clone().map(|c| {
            let head = &self.heads[c];
            let sorted = self.sorted.filter(|s| s.0 == c).map(|s| s.1);
            div()
                .id(("head", c))
                .relative()
                .w(px(self.widths[c]))
                .h_full()
                .flex_none()
                .px(px(9.))
                .flex()
                .items_center()
                .gap(px(5.))
                .border_r_1()
                .border_color(theme.border)
                .cursor_pointer()
                .hover(|s| s.bg(theme.hover))
                .when(head.key, |d| d.child(small_icon("key", theme.warning).size(px(11.))))
                .child(div().truncate().font_weight(FontWeight::MEDIUM).child(head.name.clone()))
                .child(div().flex_1().min_w(px(0.)).truncate().text_size(px(11.)).text_color(theme.faint).child(head.kind.clone()))
                .children(sorted.map(|down| small_icon(if down { "down" } else { "up" }, theme.accent).size(px(11.))))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(GridEvent::Sort(c))))
                .child(
                    div()
                        .id(("width", c))
                        .absolute()
                        .right_0()
                        .top_0()
                        .w(px(6.))
                        .h_full()
                        .cursor(CursorStyle::ResizeLeftRight)
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .on_drag(WidthDrag(c), |_, _, _, cx| cx.new(|_| NoDrag)),
                )
        });
        let header = div().h(px(28.)).flex_none().flex().border_b_1().border_color(theme.border).bg(theme.island).child(div().w(px(NUMBERS)).flex_none()).child(div().w(px(lead)).flex_none()).children(heads.collect::<Vec<_>>());
        let list = uniform_list(
            "rows",
            self.count(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let theme = Theme::of(cx).clone();
                range.map(|r| this.render_row(r, shown.clone(), &theme, cx)).collect()
            }),
        )
        .track_scroll(&self.list)
        .flex_1()
        .w_full();
        div()
            .id("grid")
            .size_full()
            .track_focus(&self.focus)
            .key_context("Grid")
            .overflow_x_scroll()
            .track_scroll(&self.side)
            .bg(theme.editor)
            .font_family(CODE_FONT)
            .text_size(px(12.))
            .on_drag_move(cx.listener(|this, event: &DragMoveEvent<WidthDrag>, _, cx| {
                let c = event.drag(cx).0;
                let left: f32 = this.widths[..c].iter().sum::<f32>() + NUMBERS;
                let x = f32::from(event.event.position.x - event.bounds.left()) - f32::from(this.side.offset().x);
                this.widths[c] = (x - left).clamp(40., 1200.);
                cx.notify();
            }))
            .on_action(cx.listener(|t, _: &CellLeft, _, cx| t.step(0, -1, false, cx)))
            .on_action(cx.listener(|t, _: &CellRight, _, cx| t.step(0, 1, false, cx)))
            .on_action(cx.listener(|t, _: &crate::editor::Up, _, cx| t.step(-1, 0, false, cx)))
            .on_action(cx.listener(|t, _: &crate::editor::Down, _, cx| t.step(1, 0, false, cx)))
            .on_action(cx.listener(|t, _: &crate::editor::PageUp, _, cx| t.step(-25, 0, false, cx)))
            .on_action(cx.listener(|t, _: &crate::editor::PageDown, _, cx| t.step(25, 0, false, cx)))
            .on_action(cx.listener(|t, _: &GrowLeft, _, cx| t.step(0, -1, true, cx)))
            .on_action(cx.listener(|t, _: &GrowRight, _, cx| t.step(0, 1, true, cx)))
            .on_action(cx.listener(|t, _: &GrowUp, _, cx| t.step(-1, 0, true, cx)))
            .on_action(cx.listener(|t, _: &GrowDown, _, cx| t.step(1, 0, true, cx)))
            .on_action(cx.listener(|t, _: &FirstCell, _, cx| t.select(0, 0, false, cx)))
            .on_action(cx.listener(|t, _: &LastCell, _, cx| t.select(usize::MAX, usize::MAX, false, cx)))
            .on_action(cx.listener(|t, _: &EditCell, window, cx| if t.field.is_none() { t.edit(None, window, cx) }))
            .on_action(cx.listener(|t, _: &SetNull, _, cx| if t.editable { t.put(None, cx) }))
            .on_action(cx.listener(|t, _: &ClearCell, _, cx| if t.editable && t.field.is_none() { t.put(Some(String::new()), cx) }))
            .on_action(cx.listener(|t, _: &CopyCells, _, cx| if t.field.is_none() {
                let text = t.text(Format::Tabs, false, "");
                cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(text));
            }))
            // Typing on a cell replaces it, as in a spreadsheet.
            .on_key_down(cx.listener(|t, event: &KeyDownEvent, window, cx| {
                let k = &event.keystroke;
                if t.field.is_none() && t.editable && !k.modifiers.control && !k.modifiers.platform && !k.modifiers.alt && let Some(text) = k.key_char.clone().filter(|c| !c.chars().any(char::is_control)) {
                    t.edit(Some(text), window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(div().w(px(total)).min_w(relative(1.)).h_full().flex().flex_col().child(header).child(list))
    }
}

/// Splits comma, semicolon or tab separated text into rows, honouring quotes.
pub fn read_csv(text: &str) -> Vec<Vec<String>> {
    let first = text.lines().next().unwrap_or_default();
    let mark = [',', '\t', ';', '|'].into_iter().max_by_key(|m| first.matches(*m).count()).unwrap_or(',');
    let (mut rows, mut row, mut cell, mut quoted) = (Vec::new(), Vec::new(), String::new(), false);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => { cell.push('"'); chars.next(); }
            '"' if quoted || cell.is_empty() => quoted = !quoted,
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            c if c == mark && !quoted => row.push(std::mem::take(&mut cell)),
            c => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows
}

#[cfg(test)]
mod tests {
    #[core::prelude::v1::test]
    fn reads_csv() {
        let rows = super::read_csv("a,b\r\n\"x, \"\"y\"\"\",2\n\"two\nlines\",\n");
        assert_eq!(rows, [vec!["a", "b"], vec!["x, \"y\"", "2"], vec!["two\nlines", ""]]);
        assert_eq!(super::read_csv("a;b\n1;2")[1], ["1", "2"]);
    }
}
