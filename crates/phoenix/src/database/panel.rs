//! The Database window: connections, schemas, tables and columns as one filterable tree.
use super::{Databases, State};
use crate::editor::{Editor, EditorEvent};
use crate::panels::list_row;
use crate::theme::Theme;
use crate::ui::*;
use crate::workspace::{MenuItem, Workspace};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use phoenix_db::{Column, Table, sql};
use std::collections::HashSet;
use std::ops::Range;

enum Row {
    Connection(usize),
    Note(String, bool),
    Schema(String, String, bool),
    Table(String, Table),
    Column(Column),
}

pub struct DatabasePanel {
    databases: Entity<Databases>,
    workspace: WeakEntity<Workspace>,
    open: HashSet<String>,
    filter: Entity<Editor>,
    selected: Option<String>,
}

impl DatabasePanel {
    pub fn new(databases: Entity<Databases>, workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&databases, |_, _, cx| cx.notify()).detach();
        let filter = Editor::field("Filter tables", window, cx);
        cx.subscribe(&filter, |_, _, event, cx| if matches!(event, EditorEvent::Changed) { cx.notify() }).detach();
        Self { databases, workspace, open: HashSet::new(), filter, selected: None }
    }

    fn rows(&self, cx: &App) -> Vec<Row> {
        let filter = self.filter.read(cx).text(cx).trim().to_lowercase();
        let mut rows = Vec::new();
        for (i, c) in self.databases.read(cx).connections.iter().enumerate() {
            let name = &c.source.name;
            rows.push(Row::Connection(i));
            match &c.state {
                State::Failed(error) => rows.push(Row::Note(error.clone(), true)),
                State::Opening => rows.push(Row::Note("Connecting…".into(), false)),
                State::Open if !self.open.contains(&format!("closed:{name}")) => {
                    let several = c.schemas.len() > 1;
                    for (n, schema) in c.schemas.iter().enumerate() {
                        let key = format!("{name}/{}", schema.name);
                        // The first schema is open from the start, others when asked.
                        let open = !several || (n == 0) != self.open.contains(&key);
                        if several && (filter.is_empty() || schema.tables.is_some()) {
                            rows.push(Row::Schema(name.clone(), schema.name.clone(), open));
                        }
                        if !open {
                            continue;
                        }
                        let Some(tables) = &schema.tables else {
                            if schema.loading {
                                rows.push(Row::Note("Reading…".into(), false));
                            }
                            continue;
                        };
                        for table in tables.iter().filter(|t| filter.is_empty() || t.name.to_lowercase().contains(&filter)) {
                            rows.push(Row::Table(name.clone(), table.clone()));
                            if self.open.contains(&format!("{key}/{}", table.name))
                                && let Some(columns) = schema.columns.as_ref().and_then(|c| c.get(&table.name))
                            {
                                rows.extend(columns.iter().cloned().map(Row::Column));
                            }
                        }
                        if tables.is_empty() {
                            rows.push(Row::Note("No tables".into(), false));
                        }
                    }
                }
                _ => {}
            }
        }
        rows
    }

    fn toggle(&mut self, key: String, cx: &mut Context<Self>) {
        if !self.open.remove(&key) {
            self.open.insert(key);
        }
        cx.notify();
    }

    fn connection_menu(&mut self, index: usize, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let c = &self.databases.read(cx).connections[index];
        let (source, open) = (c.source.clone(), matches!(c.state, State::Open));
        let databases = self.databases.clone();
        let name = source.name.clone();
        let mut items = Vec::new();
        {
            let (databases, name) = (databases.clone(), name.clone());
            items.push(MenuItem::new(if open { "Read again" } else { "Connect" }, move |_, _, cx| databases.update(cx, |d, cx| d.open(&name, cx))));
        }
        if open {
            let (databases, name) = (databases.clone(), name.clone());
            items.push(MenuItem::new("Disconnect", move |_, _, cx| databases.update(cx, |d, cx| d.close(&name, cx))));
        }
        let console = name.clone();
        items.push(MenuItem::new("Open console", move |w, window, cx| w.open_console(&console, None, window, cx)));
        items.push(MenuItem::separator());
        items.push(MenuItem::new("Change…", move |w, window, cx| w.edit_connection(Some(source.clone()), window, cx)));
        items.push(MenuItem::new("Remove…", move |w, window, cx| {
            let (databases, name) = (databases.clone(), name.clone());
            w.confirm("Remove connection", &format!("Forget {name} and its password? The database itself is not touched."), "Remove", window, cx, move |_, _, cx| databases.update(cx, |d, cx| d.remove(&name, cx)))
        }));
        let _ = self.workspace.update(cx, |w, cx| w.show_menu(at, items, window, cx));
    }

    fn table_menu(&mut self, connection: String, table: Table, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let kind = self.databases.read(cx).get(&connection).map(|c| c.source.kind);
        let Some(kind) = kind else { return };
        let full = format!("{}.{}", sql::quote_name(kind, &table.schema), sql::quote_name(kind, &table.name));
        let (a, b, c, d) = (connection.clone(), connection.clone(), connection.clone(), connection);
        let (t, u) = (table.clone(), table.clone());
        let name = table.name.clone();
        let select = format!("select * from {full};\n");
        let drop = format!("drop {} {full};\n", if table.view { "view" } else { "table" });
        let items = vec![
            MenuItem::new("Open data", move |w, window, cx| w.open_table(&a, &t, window, cx)),
            MenuItem::new("Show definition", move |w, window, cx| w.show_definition(&b, &u, window, cx)),
            MenuItem::new("Query in console", move |w, window, cx| w.open_console(&c, Some(select.clone()), window, cx)),
            MenuItem::separator(),
            MenuItem::new("Copy name", move |_, _, cx| cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(name.clone()))),
            // Written, not run: dropping something should take one more deliberate step.
            MenuItem::new("Write a drop statement", move |w, window, cx| w.open_console(&d, Some(drop.clone()), window, cx)),
        ];
        let _ = self.workspace.update(cx, |w, cx| w.show_menu(at, items, window, cx));
    }

    fn render_row(&self, i: usize, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::of(cx).clone();
        let arrow = |open: bool| small_icon(if open { "down" } else { "right" }, theme.muted).size(px(11.));
        match row {
            Row::Connection(index) => {
                let c = &self.databases.read(cx).connections[*index];
                let (name, index, open) = (c.source.name.clone(), *index, matches!(c.state, State::Open));
                let shown = open && !self.open.contains(&format!("closed:{name}"));
                let color = super::connect::COLORS.iter().find(|k| k.0 == c.source.color && !k.0.is_empty()).map(|k| Hsla::from(rgb(k.1)));
                let detail = match &c.found {
                    Some(place) if !open => format!("found in {place}"),
                    _ => c.source.kind.name().to_string(),
                };
                list_row(i, self.selected.as_ref() == Some(&name), cx)
                    .child(arrow(shown))
                    .child(icon("database", color.unwrap_or(if open { theme.accent } else { theme.muted })))
                    .child(div().flex_none().max_w(relative(0.65)).truncate().font_weight(FontWeight::MEDIUM).child(name.clone()))
                    .when(c.source.read_only, |d| d.child(div().flex_none().text_size(px(11.)).text_color(theme.warning).child("read only")))
                    .child(div().flex_1().min_w(px(0.)).truncate().text_size(px(12.)).text_color(theme.faint).child(detail))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = Some(name.clone());
                        if open { this.toggle(format!("closed:{name}"), cx) } else { this.databases.update(cx, |d, cx| d.open(&name, cx)) }
                    }))
                    .on_mouse_down(MouseButton::Right, cx.listener(move |this, event: &MouseDownEvent, window, cx| this.connection_menu(index, event.position, window, cx)))
                    .into_any_element()
            }
            Row::Note(text, error) => {
                let full = text.clone();
                div().id(("note", i)).h(px(25.)).pl(px(34.)).pr(px(8.)).flex().items_center().text_size(px(12.)).text_color(if *error { theme.error } else { theme.faint }).child(div().truncate().child(text.replace('\n', " "))).when(*error, |d| d.tooltip(move |_, cx| tooltip(full.clone().into(), cx))).into_any_element()
            }
            Row::Schema(connection, schema, open) => {
                let (connection, schema) = (connection.clone(), schema.clone());
                list_row(i, false, cx)
                    .pl(px(22.))
                    .child(arrow(*open))
                    .child(icon("folder", theme.muted))
                    .child(schema.clone())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.databases.update(cx, |d, cx| {
                            let unread = d.get(&connection).and_then(|c| c.schemas.iter().find(|s| s.name == schema)).is_some_and(|s| s.tables.is_none());
                            if unread {
                                d.load(&connection, &schema, cx);
                            }
                        });
                        this.toggle(format!("{connection}/{schema}"), cx)
                    }))
                    .into_any_element()
            }
            Row::Table(connection, table) => {
                let several = self.databases.read(cx).get(connection).is_some_and(|c| c.schemas.len() > 1);
                let key = format!("{connection}/{}/{}", table.schema, table.name);
                let selected = self.selected.as_ref() == Some(&key);
                let (menu, data) = ((connection.clone(), table.clone()), (connection.clone(), table.clone()));
                let (toggle, pick) = (key.clone(), key.clone());
                list_row(i, selected, cx)
                    .pl(px(if several { 36. } else { 22. }))
                    .child(div().id(("arrow", i)).child(arrow(self.open.contains(&key))).on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle(toggle.clone(), cx)
                    })))
                    .child(icon(if table.view { "view" } else { "table" }, theme.changed))
                    .child(div().min_w(px(0.)).truncate().child(table.name.clone()))
                    .child(div().flex_1())
                    .children(table.rows.map(|n| div().flex_none().text_size(px(11.5)).text_color(theme.faint).child(short_count(n))))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        this.selected = Some(pick.clone());
                        if event.click_count() == 2 {
                            let _ = this.workspace.update(cx, |w, cx| w.open_table(&data.0, &data.1, window, cx));
                        }
                        cx.notify();
                    }))
                    .on_mouse_down(MouseButton::Right, cx.listener(move |this, event: &MouseDownEvent, window, cx| this.table_menu(menu.0.clone(), menu.1.clone(), event.position, window, cx)))
                    .into_any_element()
            }
            Row::Column(column) => list_row(i, false, cx)
                .pl(px(58.))
                .child(if column.key { small_icon("key", theme.warning) } else { small_icon("column", theme.faint) })
                .child(div().flex_none().max_w(relative(0.6)).truncate().child(column.name.clone()))
                .child(div().flex_1().min_w(px(0.)).truncate().text_size(px(12.)).text_color(theme.faint).child(format!("{}{}", column.kind, if column.nullable || column.key { "" } else { ", required" })))
                .into_any_element(),
        }
    }
}

pub fn short_count(n: i64) -> String {
    match n {
        ..10_000 => n.to_string(),
        10_000..1_000_000 => format!("{}k", n / 1000),
        1_000_000..1_000_000_000 => format!("{:.1}m", n as f64 / 1e6),
        _ => format!("{:.1}bn", n as f64 / 1e9),
    }
}

impl Render for DatabasePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let rows = self.rows(cx);
        let selected = self.selected.as_ref().and_then(|s| s.split('/').next()).map(str::to_string);
        let header = panel_header("Database", cx)
            .child(icon_button("new-connection", "plus", "New connection", cx).on_click(cx.listener(|this, _, window, cx| {
                let _ = this.workspace.update(cx, |w, cx| w.edit_connection(None, window, cx));
            })))
            .children(selected.filter(|s| self.databases.read(cx).get(s).is_some()).map(|name| {
                icon_button("console", "terminal", format!("Console for {name}"), cx).on_click(cx.listener(move |this, _, window, cx| {
                    let _ = this.workspace.update(cx, |w, cx| w.open_console(&name, None, window, cx));
                }))
            }));
        if rows.is_empty() {
            return div().size_full().flex().flex_col().child(header).child(
                div().flex_1().flex().flex_col().items_center().justify_center().gap(px(12.)).text_size(px(13.)).text_color(theme.muted).child("PostgreSQL, MySQL and SQLite").child(button("first", "New connection…", true, cx).on_click(cx.listener(|this, _, window, cx| {
                    let _ = this.workspace.update(cx, |w, cx| w.edit_connection(None, window, cx));
                }))),
            );
        }
        let count = rows.len();
        let list = uniform_list("tables", count, cx.processor(move |this, range: Range<usize>, _, cx| range.map(|i| this.render_row(i, &rows[i], cx)).collect())).px(px(6.)).flex_1();
        let search = div().mx(px(12.)).mb(px(8.)).h(px(27.)).px(px(8.)).flex_none().flex().items_center().gap(px(6.)).rounded(px(7.)).border_1().border_color(theme.border).child(small_icon("search", theme.faint)).child(div().flex_1().child(self.filter.clone()));
        div().size_full().flex().flex_col().child(header).child(search).child(list)
    }
}
