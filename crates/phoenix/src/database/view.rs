//! A table's data, a console for statements, and CSV files, each in a tab.
use super::*;
use crate::editor::{Editor, EditorEvent, Mode};
use crate::grid::{Format, Grid, GridEvent, Head, Value};
use crate::theme::Theme;
use crate::ui::*;
use crate::workspace::{MenuItem, Workspace};
use gpui::prelude::FluentBuilder as _;
use phoenix_db::{Edit, Reply};
use std::rc::Rc;
use std::time::Instant;

const PAGE: usize = 500;

fn bar(theme: &Theme) -> Div {
    div().h(px(38.)).flex_none().px(px(10.)).flex().items_center().gap(px(4.)).border_b_1().border_color(theme.border)
}

fn field(input: &Entity<Editor>, theme: &Theme) -> Div {
    div().h(px(26.)).px(px(8.)).flex().items_center().rounded(px(6.)).border_1().border_color(theme.border).overflow_hidden().child(input.clone())
}

/// The connection's name with its colour, so production looks like production.
fn badge(source: &Source, theme: &Theme) -> Div {
    let color = connect::COLORS.iter().find(|c| c.0 == source.color && !c.0.is_empty()).map(|c| Hsla::from(rgb(c.1)));
    div()
        .flex_none()
        .h(px(22.))
        .px(px(8.))
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded(px(6.))
        .text_size(px(12.))
        .bg(color.map_or(theme.hover, |c| c.opacity(0.2)))
        .text_color(color.unwrap_or(theme.text))
        .child(small_icon("database", color.unwrap_or(theme.muted)))
        .child(source.name.clone())
}

/// Copying and saving the cells of a grid, for its context menu.
fn copy_items(grid: &Entity<Grid>, table: &str) -> Vec<MenuItem> {
    let copy = |label: &str, format: Format| {
        let (grid, table) = (grid.clone(), table.to_string());
        MenuItem::new(label, move |_, _, cx| {
            let text = grid.read(cx).text(format, false, &table);
            cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(text));
        })
    };
    let save = |label: &str, format: Format, extension: &'static str| {
        let (grid, table) = (grid.clone(), table.to_string());
        MenuItem::new(label, move |_, window, cx| {
            let text = grid.read(cx).text(format, true, &table);
            let name = format!("{}.{extension}", table.rsplit('.').next().unwrap_or("result").trim_matches(['"', '`']));
            let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
            let path = cx.prompt_for_new_path(&home, Some(&name));
            cx.spawn_in(window, async move |this, cx| {
                let Ok(Ok(Some(path))) = path.await else { return };
                let result = std::fs::write(&path, text);
                let _ = this.update(cx, |w: &mut Workspace, cx| match result {
                    Ok(()) => w.show_toast(format!("Saved {}", path.display()), false, cx),
                    Err(error) => w.show_toast(format!("Could not save: {error}"), true, cx),
                });
            })
            .detach();
        })
    };
    vec![
        copy("Copy", Format::Tabs),
        copy("Copy as CSV", Format::Csv),
        copy("Copy as JSON", Format::Json),
        copy("Copy as Markdown", Format::Markdown),
        copy("Copy as INSERT", Format::Insert),
        MenuItem::separator(),
        save("Save all shown rows as CSV…", Format::Csv, "csv"),
        save("Save all shown rows as JSON…", Format::Json, "json"),
    ]
}

/// The selected value in full, with JSON laid out.
fn value_side(grid: &Entity<Grid>, theme: &Theme, cx: &App) -> Div {
    let g = grid.read(cx);
    let (row, column) = g.cell();
    let value = if row < g.count() { g.value(row, column) } else { None };
    let text = match value {
        None => "null".to_string(),
        Some(v) if v.trim_start().starts_with(['{', '[']) => serde_json::from_str::<serde_json::Value>(&v).ok().and_then(|j| serde_json::to_string_pretty(&j).ok()).unwrap_or(v),
        Some(v) => v,
    };
    let end = text.char_indices().nth(40_000).map_or(text.len(), |(i, _)| i);
    let name = g.heads.get(column).map(|h| h.name.clone()).unwrap_or_default();
    div()
        .w(px(320.))
        .h_full()
        .flex_none()
        .border_l_1()
        .border_color(theme.border)
        .flex()
        .flex_col()
        .child(div().px(px(12.)).py(px(8.)).text_size(px(12.)).text_color(theme.muted).child(name))
        .child(div().id("value").flex_1().min_h(px(0.)).px(px(12.)).pb(px(12.)).overflow_y_scroll().font_family(crate::assets::CODE_FONT).text_size(px(12.)).children(text[..end].lines().map(|l| div().min_h(px(18.)).child(l.to_string())).collect::<Vec<_>>()))
}

fn milliseconds(time: Duration) -> String {
    if time.as_millis() < 1000 { format!("{} ms", time.as_millis()) } else { format!("{:.1} s", time.as_secs_f32()) }
}

// ---------------------------------------------------------------- a table

pub struct TableView {
    source: Source,
    table: Table,
    columns: Vec<Column>,
    databases: Entity<Databases>,
    workspace: WeakEntity<Workspace>,
    worker: Worker,
    grid: Entity<Grid>,
    condition: Entity<Editor>,
    order: Option<(usize, bool)>,
    limit: usize,
    more: bool,
    busy: Option<Instant>,
    status: String,
    error: Option<String>,
    side: bool,
    pub focus: FocusHandle,
}

impl TableView {
    pub fn new(source: Source, table: Table, databases: Entity<Databases>, workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let grid = cx.new(Grid::new);
        cx.subscribe_in(&grid, window, |this: &mut Self, _, event, window, cx| match event {
            GridEvent::Sort(column) => {
                // Up, down, and back to the table's own order.
                this.order = match this.order {
                    Some((c, false)) if c == *column => Some((c, true)),
                    Some((c, true)) if c == *column => None,
                    _ => Some((*column, false)),
                };
                this.reload(window, cx);
            }
            GridEvent::Menu(at) => this.menu(*at, window, cx),
            GridEvent::Moved | GridEvent::Changed => cx.notify(),
        })
        .detach();
        let condition = Editor::field("Filter, such as  city = 'Tehran' and total > 10", window, cx);
        cx.subscribe_in(&condition, window, |this: &mut Self, _, event, window, cx| {
            if matches!(event, EditorEvent::Confirm) {
                this.limit = PAGE;
                this.reload(window, cx);
            }
        })
        .detach();
        let names = {
            let (databases, name, table) = (databases.clone(), source.name.clone(), table.name.clone());
            Rc::new(move |text: &str, at: usize, cx: &App| {
                // Read as part of a whole statement, so columns of this table are known.
                let lead = format!("select * from {table} where ");
                databases.read(cx).get(&name).map(|c| c.complete(&format!("{lead}{text}"), lead.len() + at)).unwrap_or_default()
            })
        };
        condition.update(cx, |c, _| c.completer = Some(names));
        let worker = Worker::new(source.clone());
        let mut this = Self { source, table, columns: Vec::new(), databases, workspace, worker, grid, condition, order: None, limit: PAGE, more: false, busy: None, status: String::new(), error: None, side: false, focus: cx.focus_handle() };
        this.load(cx);
        this
    }

    fn name(&self) -> String {
        format!("{}.{}", sql::quote_name(self.source.kind, &self.table.schema), sql::quote_name(self.source.kind, &self.table.name))
    }

    /// Reads again, after a warning when that would drop changes.
    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.grid.read(cx).is_changed() {
            return self.load(cx);
        }
        let weak = cx.entity().downgrade();
        let _ = self.workspace.update(cx, |w, cx| {
            w.confirm("Unsaved changes", "Reading the table again drops the changes you have not sent.", "Drop changes", window, cx, move |_, _, cx| {
                let _ = weak.update(cx, |this, cx| this.load(cx));
            })
        });
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let kind = self.source.kind;
        let mut query = format!("select * from {}", self.name());
        let condition = self.condition.read(cx).text(cx);
        if !condition.trim().is_empty() {
            query += &format!(" where {}", condition.trim());
        }
        match self.order {
            Some((column, down)) => {
                if let Some(c) = self.columns.get(column) {
                    query += &format!(" order by {}{}", sql::quote_name(kind, &c.name), if down { " desc" } else { "" });
                }
            }
            // Without an order, rows would move about after each change.
            None => {
                let keys: Vec<String> = self.columns.iter().filter(|c| c.key).map(|c| sql::quote_name(kind, &c.name)).collect();
                if !keys.is_empty() {
                    query += &format!(" order by {}", keys.join(", "));
                }
            }
        }
        let (limit, known) = (self.limit, !self.columns.is_empty());
        let (schema, table) = (self.table.schema.clone(), self.table.name.clone());
        self.busy = Some(Instant::now());
        self.error = None;
        let answer = self.worker.call(move |s| {
            let columns = if known { None } else { Some(s.columns(&schema)?.remove(&table).unwrap_or_default()) };
            // The first read learns the key, then orders by it.
            if let Some(columns) = &columns {
                let keys: Vec<String> = columns.iter().filter(|c| c.key).map(|c| sql::quote_name(s.kind, &c.name)).collect();
                if !keys.is_empty() && !query.contains(" order by ") {
                    query += &format!(" order by {}", keys.join(", "));
                }
            }
            Ok((columns, s.run(&query, limit)?))
        });
        cx.spawn(async move |this, cx| {
            let result = answer.await.unwrap_or_else(|_| Err(anyhow::anyhow!("the connection closed")));
            let _ = this.update(cx, |this, cx| {
                this.busy = None;
                match result {
                    Ok((columns, reply)) => {
                        if let Some(columns) = columns {
                            this.columns = columns;
                        }
                        this.show(reply, cx);
                    }
                    Err(error) => this.error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn show(&mut self, reply: Reply, cx: &mut Context<Self>) {
        let heads: Vec<Head> = reply.columns.iter().map(|name| {
            let known = self.columns.iter().find(|c| c.name == *name);
            Head { name: name.clone(), kind: known.map(|c| c.kind.clone()).unwrap_or_default(), key: known.is_some_and(|c| c.key) }
        }).collect();
        self.more = reply.more;
        let total = self.table.rows.filter(|_| reply.more).map(|n| format!(" of about {}", panel::short_count(n))).unwrap_or_default();
        self.status = format!("{}{} rows{total}, {}", reply.rows.len(), if reply.more { "+" } else { "" }, milliseconds(reply.time));
        // Without a key there is no safe way to say which row a change is for.
        let editable = !self.table.view && !self.source.read_only && heads.iter().any(|h| h.key);
        let order = self.order;
        self.grid.update(cx, |g, cx| {
            g.set(heads, reply.rows, cx);
            g.editable = editable;
            g.sorted = order;
        });
    }

    fn edits(&self, cx: &App) -> Vec<Edit> {
        let g = self.grid.read(cx);
        let name = |c: usize| g.heads[c].name.clone();
        let key = |row: usize| -> Vec<(String, Value)> { g.heads.iter().enumerate().filter(|(_, h)| h.key).map(|(c, h)| (h.name.clone(), g.rows[row][c].clone())).collect() };
        let mut out: Vec<Edit> = g.removed.iter().map(|row| Edit::Delete { key: key(*row) }).collect();
        let mut row_edits: BTreeMap<usize, Vec<(String, Value)>> = BTreeMap::new();
        for ((row, column), value) in &g.edits {
            row_edits.entry(*row).or_default().push((name(*column), value.clone()));
        }
        out.extend(row_edits.into_iter().map(|(row, set)| Edit::Update { key: key(row), set }));
        out.extend(g.added.iter().map(|row| Edit::Insert(row.iter().enumerate().filter_map(|(c, v)| Some((name(c), v.clone()?))).collect())));
        out
    }

    /// Shows exactly what will run, then runs it as one transaction.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let table = self.name();
        let statements: Vec<String> = self.edits(cx).iter().map(|e| e.sql(self.source.kind, &table)).collect();
        if statements.is_empty() {
            return;
        }
        let shown = statements.iter().take(12).map(|s| format!("{s};")).collect::<Vec<_>>().join("\n") + &if statements.len() > 12 { format!("\nand {} more", statements.len() - 12) } else { String::new() };
        let title = format!("Send {} change{} to {}", statements.len(), if statements.len() == 1 { "" } else { "s" }, self.source.name);
        let weak = cx.entity().downgrade();
        let _ = self.workspace.update(cx, |w, cx| {
            w.confirm(&title, &shown, "Send", window, cx, move |_, _, cx| {
                let statements = statements.clone();
                let _ = weak.update(cx, |this, cx| this.send(statements, cx));
            })
        });
    }

    fn send(&mut self, statements: Vec<String>, cx: &mut Context<Self>) {
        self.busy = Some(Instant::now());
        self.error = None;
        let name = self.source.name.clone();
        let answer = self.worker.call(move |s| {
            let result = s.apply(&statements);
            statements.iter().for_each(|sql| remember(&name, sql, result.is_ok()));
            result
        });
        cx.spawn(async move |this, cx| {
            let result = answer.await.unwrap_or_else(|_| Err(anyhow::anyhow!("the connection closed")));
            let _ = this.update(cx, |this, cx| {
                this.busy = None;
                match result {
                    // Read again: the database may have filled in or changed values.
                    Ok(_) => this.load(cx),
                    // The changes stay in the grid, to be corrected.
                    Err(error) => this.error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let mut items = copy_items(&self.grid, &self.name());
        let g = self.grid.read(cx);
        let (row, column) = g.cell();
        if let (Some(head), true) = (g.heads.get(column), row < g.rows.len()) {
            let condition = match g.value(row, column) {
                None => format!("{} is null", sql::quote_name(self.source.kind, &head.name)),
                Some(v) => format!("{} = {}", sql::quote_name(self.source.kind, &head.name), sql::quote_value(self.source.kind, Some(&v))),
            };
            let weak = cx.entity().downgrade();
            items.push(MenuItem::separator());
            items.push(MenuItem::new("Show only rows with this value", move |_, window, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.condition.update(cx, |c, cx| c.set_value(&condition, cx));
                    this.reload(window, cx);
                });
            }));
            items.extend(self.follow(row, column, cx));
        }
        if self.grid.read(cx).editable {
            let (a, b) = (self.grid.clone(), self.grid.clone());
            items.push(MenuItem::separator());
            items.push(MenuItem::new("Set to null", move |_, window, cx| {
                a.read(cx).focus.clone().focus(window, cx);
                window.dispatch_action(Box::new(crate::grid::SetNull), cx);
            }));
            items.push(MenuItem::new("Delete or keep these rows", move |_, _, cx| b.update(cx, |g, cx| g.toggle_removed(cx))));
        }
        let _ = self.workspace.update(cx, |w, cx| w.show_menu(at, items, window, cx));
    }

    /// Jumps along foreign keys, to the row this one points at and to the rows that point here.
    fn follow(&self, row: usize, column: usize, cx: &App) -> Vec<MenuItem> {
        let g = self.grid.read(cx);
        let Some(connection) = self.databases.read(cx).get(&self.source.name) else { return Vec::new() };
        let Some(schema) = connection.schemas.iter().find(|s| s.name == self.table.schema) else { return Vec::new() };
        let kind = self.source.kind;
        let value = |name: &str| g.heads.iter().position(|h| h.name == name).and_then(|c| g.value(row, c));
        let mut items = Vec::new();
        for link in schema.links.iter().flat_map(|l| l.iter()) {
            let (label, target, theirs, mine) = if link.table == self.table.name && link.columns.contains(&g.heads[column].name) {
                (format!("Go to {}", link.to_table), &link.to_table, &link.to_columns, &link.columns)
            } else if link.to_table == self.table.name {
                (format!("Show its {}", link.table), &link.table, &link.columns, &link.to_columns)
            } else {
                continue;
            };
            let parts: Option<Vec<String>> = theirs.iter().zip(mine).map(|(t, m)| Some(format!("{} = {}", sql::quote_name(kind, t), sql::quote_value(kind, Some(&value(m)?))))).collect();
            let Some(condition) = parts.map(|p| p.join(" and ")) else { continue };
            let Some(table) = schema.tables.iter().flatten().find(|t| t.name == *target).cloned() else { continue };
            let name = self.source.name.clone();
            items.push(MenuItem::new(label, move |w, window, cx| w.open_table_where(&name, &table, Some(condition.clone()), window, cx)));
        }
        items
    }

    pub fn set_condition(&mut self, condition: &str, cx: &mut Context<Self>) {
        self.condition.update(cx, |c, cx| c.set_value(condition, cx));
        self.load(cx);
    }
}

impl Render for TableView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let (editable, changed) = { let g = self.grid.read(cx); (g.editable, g.edits.keys().map(|k| k.0).collect::<std::collections::HashSet<_>>().len() + g.added.len() + g.removed.len()) };
        let status = match (&self.error, self.busy) {
            (_, Some(_)) => "Working…".to_string(),
            _ => self.status.clone(),
        };
        let why = if editable || self.columns.is_empty() { None } else if self.source.read_only { Some("read only connection") } else if self.table.view { Some("a view") } else { Some("no primary key, so read only") };
        let top = bar(&theme)
            .child(badge(&self.source, &theme))
            .child(field(&self.condition, &theme).flex_1().ml(px(4.)))
            .child(icon_button("reload", "refresh", "Read again", cx).on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))))
            .when(editable, |d| {
                d.child(icon_button("add-row", "plus", "New row", cx).on_click(cx.listener(|this, _, window, cx| this.grid.update(cx, |g, cx| g.add_row(window, cx)))))
                    .child(icon_button("remove-row", "minus", "Delete the selected rows", cx).on_click(cx.listener(|this, _, _, cx| this.grid.update(cx, |g, cx| g.toggle_removed(cx)))))
            })
            .child(icon_button("side", "split", "Show the whole value", cx).on_click(cx.listener(|this, _, _, cx| {
                this.side = !this.side;
                cx.notify();
            })))
            .when(changed > 0, |d| {
                d.child(button("revert", "Revert", false, cx).h(px(26.)).on_click(cx.listener(|this, _, _, cx| this.grid.update(cx, |g, cx| g.revert(cx)))))
                    .child(button("submit", format!("Send {changed}…"), true, cx).h(px(26.)).on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))))
            });
        let bottom = div()
            .h(px(28.))
            .flex_none()
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(12.))
            .border_t_1()
            .border_color(theme.border)
            .text_size(px(12.))
            .text_color(theme.muted)
            .child(status)
            .when(self.more && self.busy.is_none(), |d| {
                d.child(div().id("more").text_color(theme.accent).cursor_pointer().child("Load more").on_click(cx.listener(|this, _, window, cx| {
                    this.limit *= 4;
                    this.reload(window, cx);
                })))
            })
            .child(div().flex_1())
            .children(why.map(|w| div().text_color(theme.faint).child(w)));
        div()
            .size_full()
            .track_focus(&self.focus)
            .key_context("Table")
            .flex()
            .flex_col()
            .bg(theme.editor)
            .on_action(cx.listener(|this, _: &SubmitChanges, window, cx| this.submit(window, cx)))
            .child(top)
            .children(self.error.clone().map(|e| div().flex_none().px(px(12.)).py(px(8.)).bg(theme.removed_bg).text_size(px(12.5)).child(e)))
            .child(div().flex_1().min_h(px(0.)).flex().child(div().flex_1().min_w(px(0.)).h_full().child(self.grid.clone())).when(self.side, |d| d.child(value_side(&self.grid, &theme, cx))))
            .child(bottom)
    }
}

// ---------------------------------------------------------------- the console

struct Shown {
    title: String,
    sql: String,
    grid: Entity<Grid>,
    status: String,
    more: bool,
    limit: usize,
}

pub struct Console {
    source: Source,
    workspace: WeakEntity<Workspace>,
    worker: Worker,
    pub editor: Entity<Editor>,
    results: Vec<Shown>,
    active: usize,
    running: Option<Instant>,
    message: Option<(bool, String)>,
    in_transaction: bool,
    side: bool,
    height: f32,
    ticker: Task<()>,
    pub focus: FocusHandle,
}

struct HeightDrag;

impl Console {
    pub fn new(source: Source, buffer: Entity<crate::buffer::Buffer>, databases: Entity<Databases>, project: &Entity<Project>, workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let weak = project.downgrade();
        let editor = cx.new(|cx| Editor::new(buffer, Some(weak), Mode::Code, window, cx));
        let name = source.name.clone();
        editor.update(cx, |e, _| e.completer = Some(Rc::new(move |text: &str, at: usize, cx: &App| databases.read(cx).get(&name).map(|c| c.complete(text, at)).unwrap_or_default())));
        Self { worker: Worker::new(source.clone()), source, workspace, editor, results: Vec::new(), active: 0, running: None, message: None, in_transaction: false, side: false, height: 300., ticker: Task::ready(()), focus: cx.focus_handle() }
    }

    pub fn insert(&mut self, text: &str, cx: &mut Context<Self>) {
        self.editor.update(cx, |e, cx| {
            let end = e.buffer.read(cx).len();
            let lead = if end == 0 || e.buffer.read(cx).text().ends_with("\n\n") { "" } else if e.buffer.read(cx).text().ends_with('\n') { "\n" } else { "\n\n" };
            let text = format!("{lead}{text}");
            e.replace(vec![(end..end, text.clone())], false, cx);
            e.select(vec![crate::buffer::Selection::caret(end + text.trim_end().len())], crate::editor::Reveal::Fit, cx);
        });
    }

    /// The selection, or the statement at the caret.
    fn run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        let (text, selected, head) = { let e = self.editor.read(cx); (e.text(cx), e.selected_text(cx), e.head()) };
        let statements: Vec<String> = if selected.trim().is_empty() {
            sql::statement_at(&text, head).map(|r| text[r].to_string()).into_iter().collect()
        } else {
            sql::statements(&selected).into_iter().map(|r| selected[r].to_string()).collect()
        };
        if statements.is_empty() {
            return;
        }
        let risky = statements.iter().find_map(|s| Some((s.clone(), sql::danger(s)?))).filter(|_| !self.source.read_only);
        let Some((sql, why)) = risky else { return self.start(statements, PAGE, None, cx) };
        let weak = cx.entity().downgrade();
        let shown: String = sql.chars().take(400).collect();
        let _ = self.workspace.update(cx, |w, cx| {
            w.confirm(&format!("Run this on {}?", self.source.name), &format!("It {why}.\n\n{shown}"), "Run it", window, cx, move |_, _, cx| {
                let statements = statements.clone();
                let _ = weak.update(cx, |this, cx| this.start(statements, PAGE, None, cx));
            })
        });
    }

    fn start(&mut self, statements: Vec<String>, limit: usize, again: Option<usize>, cx: &mut Context<Self>) {
        self.running = Some(Instant::now());
        self.message = None;
        let name = self.source.name.clone();
        let answer = self.worker.call(move |s| {
            let mut replies = Vec::new();
            for sql in statements {
                let result = s.run(&sql, limit);
                remember(&name, &sql, result.is_ok());
                let failed = result.is_err();
                replies.push((sql, result));
                if failed {
                    break;
                }
            }
            Ok((replies, s.in_transaction))
        });
        // Keeps the clock on screen moving.
        self.ticker = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let result = answer.await.unwrap_or_else(|_| Err(anyhow::anyhow!("the connection closed")));
            let _ = this.update(cx, |this, cx| {
                this.running = None;
                this.ticker = Task::ready(());
                match result {
                    Ok((replies, open)) => {
                        this.in_transaction = open;
                        let count = replies.len();
                        for (sql, reply) in replies {
                            match reply {
                                Ok(reply) if reply.columns.is_empty() => {
                                    let n = reply.affected.unwrap_or(0);
                                    let what = match sql::first_word(&sql).as_str() {
                                        "INSERT" | "UPDATE" | "DELETE" | "REPLACE" | "MERGE" | "WITH" => format!("{n} row{} changed", if n == 1 { "" } else { "s" }),
                                        _ => "Done".into(),
                                    };
                                    let lead = if count > 1 { format!("{count} statements ran. Last: ") } else { String::new() };
                                    this.message = Some((true, format!("{lead}{what}, {}", milliseconds(reply.time))));
                                }
                                Ok(reply) => this.show(sql, reply, limit, again, cx),
                                Err(error) => this.message = Some((false, format!("{error:#}"))),
                            }
                        }
                    }
                    Err(error) => this.message = Some((false, format!("{error:#}"))),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn show(&mut self, sql: String, reply: Reply, limit: usize, again: Option<usize>, cx: &mut Context<Self>) {
        let title = sql::tables_in(&sql).first().map(|t| t.0.clone()).unwrap_or_else(|| "Result".into());
        let status = format!("{}{} rows, {}", reply.rows.len(), if reply.more { "+" } else { "" }, milliseconds(reply.time));
        // Kinds are not sent with text results; numbers are recognised by looking.
        let heads: Vec<Head> = reply.columns.iter().enumerate().map(|(c, name)| {
            let mut values = reply.rows.iter().take(50).filter_map(|r| r[c].as_deref()).peekable();
            let number = values.peek().is_some() && values.all(|v| v.parse::<f64>().is_ok());
            Head { name: name.clone(), kind: if number { "number".into() } else { String::new() }, key: false }
        }).collect();
        let at = again.filter(|a| *a < self.results.len()).or_else(|| self.results.iter().position(|r| r.sql == sql));
        let grid = match at {
            Some(at) => self.results[at].grid.clone(),
            None => {
                let grid = cx.new(Grid::new);
                let weak = self.workspace.clone();
                cx.subscribe(&grid, move |this: &mut Self, grid, event, cx| match event {
                    GridEvent::Menu(at) => {
                        let (items, at, weak) = (copy_items(&grid, "result"), *at, weak.clone());
                        cx.defer(move |cx| {
                            let _ = weak.update(cx, |w, cx| w.menu_later(at, items, cx));
                        });
                    }
                    GridEvent::Sort(column) => this.sort(&grid, *column, cx),
                    _ => cx.notify(),
                })
                .detach();
                grid
            }
        };
        grid.update(cx, |g, cx| g.set(heads, reply.rows, cx));
        let shown = Shown { title, sql, grid, status, more: reply.more, limit };
        match at {
            Some(at) => {
                self.results[at] = shown;
                self.active = at;
            }
            None => {
                self.results.push(shown);
                if self.results.len() > 8 {
                    self.results.remove(0);
                }
                self.active = self.results.len() - 1;
            }
        }
    }

    /// Orders the rows already here. The statement decides which rows those are.
    fn sort(&mut self, grid: &Entity<Grid>, column: usize, cx: &mut Context<Self>) {
        grid.update(cx, |g, cx| {
            let down = g.sorted == Some((column, false));
            let mut rows = (*g.rows).clone();
            let number = crate::grid::is_number(&g.heads[column].kind);
            rows.sort_by(|a, b| {
                let order = match (&a[column], &b[column]) {
                    (Some(a), Some(b)) if number => a.parse::<f64>().unwrap_or(0.).total_cmp(&b.parse::<f64>().unwrap_or(0.)),
                    (a, b) => a.is_none().cmp(&b.is_none()).then_with(|| a.cmp(b)),
                };
                if down { order.reverse() } else { order }
            });
            g.rows = Rc::new(rows);
            g.sorted = Some((column, down));
            cx.notify();
        });
    }

    fn history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (weak, name) = (cx.entity().downgrade(), self.source.name.clone());
        let _ = self.workspace.update(cx, |w, cx| w.query_history(&name, weak, window, cx));
    }
}

impl Render for Console {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let keys = |action: &dyn Action, cx: &App| crate::dialogs::shortcut(action, cx).map(|k| format!(" ({k})")).unwrap_or_default();
        let run_tip = format!("Run the statement at the caret{}", keys(&RunStatement, cx));
        let top = bar(&theme)
            .child(match self.running {
                Some(_) => icon_button("cancel-run", "stop", "Stop", cx).child(div().absolute().child(icon("stop", theme.error))).on_click(cx.listener(|this, _, _, _| this.worker.cancel())),
                None => icon_button("run", "play", run_tip, cx).child(div().absolute().child(icon("play", theme.added))).on_click(cx.listener(|this, _, window, cx| this.run(window, cx))),
            })
            .child(badge(&self.source, &theme))
            .when(self.source.read_only, |d| d.child(div().px(px(6.)).text_size(px(12.)).text_color(theme.warning).child("read only")))
            .children(self.running.map(|t| div().px(px(6.)).text_size(px(12.)).text_color(theme.muted).child(format!("Running, {:.1} s", t.elapsed().as_secs_f32()))))
            .child(div().flex_1())
            .when(self.in_transaction, |d| {
                d.child(div().px(px(6.)).text_size(px(12.)).text_color(theme.warning).child("Transaction open"))
                    .child(button("rollback", "Roll back", false, cx).h(px(26.)).on_click(cx.listener(|this, _, _, cx| this.start(vec!["rollback".into()], PAGE, None, cx))))
                    .child(button("commit", "Commit", true, cx).h(px(26.)).on_click(cx.listener(|this, _, _, cx| this.start(vec!["commit".into()], PAGE, None, cx))))
            })
            .child(icon_button("history", "history", format!("History{}", keys(&QueryHistory, cx)), cx).on_click(cx.listener(|this, _, window, cx| this.history(window, cx))))
            .child(icon_button("side", "split", "Show the whole value", cx).on_click(cx.listener(|this, _, _, cx| {
                this.side = !this.side;
                cx.notify();
            })));
        let message = self.message.clone().map(|(ok, text)| {
            div().id("message").flex_none().max_h(px(140.)).overflow_y_scroll().px(px(12.)).py(px(8.)).when(!ok, |d| d.bg(theme.removed_bg)).when(ok, |d| d.text_color(theme.muted)).border_t_1().border_color(theme.border).text_size(px(12.5)).line_height(px(18.)).child(text)
        });
        let result = self.results.get(self.active).map(|shown| {
            let tabs = self.results.iter().enumerate().map(|(i, r)| {
                let on = i == self.active;
                div()
                    .id(("result", i))
                    .h(px(24.))
                    .px(px(8.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .when(on, |d| d.bg(theme.selected))
                    .when(!on, |d| d.hover(|s| s.bg(theme.hover)))
                    .child(div().max_w(px(150.)).truncate().child(r.title.clone()))
                    .child(div().id(("end", i)).child(small_icon("close", theme.faint).size(px(10.))).on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.results.remove(i);
                        this.active = this.active.min(this.results.len().saturating_sub(1));
                        cx.notify();
                    })))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.active = i;
                        cx.notify();
                    }))
            });
            let (sql, limit, at) = (shown.sql.clone(), shown.limit, self.active);
            div()
                .h(px(self.height))
                .flex_none()
                .flex()
                .flex_col()
                .child(div().id("height").h(px(5.)).w_full().flex_none().border_t_1().border_color(theme.border).cursor(CursorStyle::ResizeUpDown).on_drag(HeightDrag, |_, _, _, cx| cx.new(|_| NoDrag)))
                .child(
                    div()
                        .h(px(32.))
                        .flex_none()
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .border_b_1()
                        .border_color(theme.border)
                        .children(tabs.collect::<Vec<_>>())
                        .child(div().flex_1())
                        .child(div().flex_none().text_size(px(12.)).text_color(theme.muted).child(shown.status.clone()))
                        .when(shown.more, |d| {
                            d.child(div().id("more").pl(px(10.)).pr(px(4.)).text_size(px(12.)).text_color(theme.accent).cursor_pointer().child("Load more").on_click(cx.listener(move |this, _, _, cx| {
                                if this.running.is_none() {
                                    this.start(vec![sql.clone()], limit * 4, Some(at), cx)
                                }
                            })))
                        }),
                )
                .child(div().flex_1().min_h(px(0.)).flex().child(div().flex_1().min_w(px(0.)).h_full().child(shown.grid.clone())).when(self.side, |d| d.child(value_side(&shown.grid, &theme, cx))))
        });
        div()
            .size_full()
            .track_focus(&self.focus)
            .key_context("Console")
            .flex()
            .flex_col()
            .bg(theme.editor)
            .on_action(cx.listener(|this, _: &RunStatement, window, cx| this.run(window, cx)))
            .on_action(cx.listener(|this, _: &StopStatement, _, _| this.worker.cancel()))
            .on_action(cx.listener(|this, _: &QueryHistory, window, cx| this.history(window, cx)))
            .on_drag_move(cx.listener(|this, event: &DragMoveEvent<HeightDrag>, _, cx| {
                let b = event.bounds;
                this.height = f32::from(b.bottom() - event.event.position.y).clamp(90., f32::from(b.size.height) - 120.);
                cx.notify();
            }))
            .child(top)
            .child(div().flex_1().min_h(px(0.)).child(self.editor.clone()))
            .children(message)
            .children(result)
    }
}

// ---------------------------------------------------------------- CSV

/// A CSV file as a table, following its text.
pub struct CsvView {
    grid: Entity<Grid>,
    buffer: Entity<crate::buffer::Buffer>,
    _subscription: Subscription,
}

impl CsvView {
    pub fn new(buffer: Entity<crate::buffer::Buffer>, cx: &mut Context<Self>) -> Self {
        let grid = cx.new(Grid::new);
        let subscription = cx.subscribe(&buffer, |this: &mut Self, _, event, cx| {
            if matches!(event, crate::buffer::BufferEvent::Edited(_)) {
                this.read(cx);
            }
        });
        let mut this = Self { grid, buffer, _subscription: subscription };
        this.read(cx);
        this
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let mut rows = crate::grid::read_csv(self.buffer.read(cx).text()).into_iter();
        let mut names = rows.next().unwrap_or_default();
        let rows: Vec<Vec<Value>> = rows.map(|r| r.into_iter().map(Some).collect()).collect();
        let widest = rows.iter().map(Vec::len).max().unwrap_or(0);
        (names.len()..widest).for_each(|n| names.push(format!("column {}", n + 1)));
        let heads = names.into_iter().enumerate().map(|(c, name)| {
            let mut values = rows.iter().take(50).filter_map(|r: &Vec<Value>| r.get(c)?.as_deref()).filter(|v| !v.is_empty()).peekable();
            let number = values.peek().is_some() && values.all(|v| v.parse::<f64>().is_ok());
            Head { name, kind: if number { "number".into() } else { String::new() }, key: false }
        });
        let heads = heads.collect();
        self.grid.update(cx, |g, cx| g.set(heads, rows, cx));
    }
}

impl Render for CsvView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.grid.clone()
    }
}
