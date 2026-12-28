//! Database commands: opening tables and consoles, and choosing from the history.
use super::navigate::{glyph, item};
use super::*;
use crate::database::connect::{Connect, Done};
use crate::database::view::{Console, TableView};
use crate::database::{self, Databases};
use crate::picker::{Item, fixed};
use phoenix_db::{Source, Table};

impl Workspace {
    /// The connections, read the first time anything asks for them.
    pub fn databases(&mut self, cx: &mut Context<Self>) -> Entity<Databases> {
        let project = self.project.clone();
        if let Some(databases) = project.read(cx).databases.clone() {
            return databases;
        }
        let databases = cx.new(|cx| Databases::new(&project, cx));
        project.update(cx, |p, _| p.databases = Some(databases.clone()));
        databases
    }

    pub fn edit_connection(&mut self, source: Option<Source>, window: &mut Window, cx: &mut Context<Self>) {
        let databases = self.databases(cx);
        let view = cx.new(|cx| Connect::new(databases, source, window, cx));
        let subscription = cx.subscribe_in(&view, window, |this, _, _: &Done, window, cx| this.dismiss(window, cx));
        let focus = view.read(cx).focus.clone();
        self.set_overlay(Overlay::Connect(view), focus, vec![subscription], window, cx);
        self.show_tool(Tool::Database, cx);
    }

    pub fn open_table(&mut self, connection: &str, table: &Table, window: &mut Window, cx: &mut Context<Self>) {
        self.open_table_where(connection, table, None, window, cx);
    }

    pub fn open_table_where(&mut self, connection: &str, table: &Table, condition: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let databases = self.databases(cx);
        let Some(source) = databases.read(cx).get(connection).map(|c| c.source.clone()) else { return };
        // A filtered jump gets a tab of its own, so the way back stays open.
        let key = format!("table:{connection}/{}/{}/{}", table.schema, table.name, condition.clone().unwrap_or_default());
        let weak = cx.entity().downgrade();
        let known = self.panes.iter().flat_map(|p| &p.tabs).any(|t| matches!(t, Tab::View(v) if v.key == key));
        let (view, focus): (AnyView, FocusHandle) = if known {
            (cx.new(|_| crate::ui::NoDrag).into(), cx.focus_handle())
        } else {
            let view = cx.new(|cx| {
                let mut view = TableView::new(source, table.clone(), databases, weak, window, cx);
                if let Some(condition) = &condition {
                    view.set_condition(condition, cx);
                }
                view
            });
            let focus = view.read(cx).focus.clone();
            (view.into(), focus)
        };
        self.open_view(ViewTab { key, title: table.name.clone().into(), icon: "table", path: None, view, focus }, window, cx);
    }

    pub fn open_console(&mut self, connection: &str, text: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let databases = self.databases(cx);
        let Some(source) = databases.read(cx).get(connection).map(|c| c.source.clone()) else { return };
        let closed = databases.read(cx).get(connection).is_some_and(|c| c.schemas.is_empty());
        if closed {
            databases.update(cx, |d, cx| d.open(connection, cx));
        }
        let path = database::console_file(&source);
        if !path.exists() {
            let _ = std::fs::create_dir_all(path.parent().unwrap());
            let _ = std::fs::write(&path, "");
        }
        self.console_over(source, &path, text, window, cx);
    }

    /// A console on any SQL file.
    fn console_over(&mut self, source: Source, path: &Path, text: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let databases = self.databases(cx);
        let key = format!("console:{}:{}", source.name, path.display());
        let console = self.consoles.get(&key).and_then(|c| c.upgrade()).unwrap_or_else(|| {
            let buffer = self.project.update(cx, |p, cx| p.open_buffer(path, cx));
            let buffer = buffer.unwrap_or_else(|_| cx.new(|cx| crate::buffer::Buffer::plain("", cx)));
            let (project, weak) = (self.project.clone(), cx.entity().downgrade());
            cx.new(|cx| Console::new(source.clone(), buffer, databases, &project, weak, window, cx))
        });
        self.consoles.insert(key.clone(), console.downgrade());
        if let Some(text) = text {
            console.update(cx, |c, cx| c.insert(&text, cx));
        }
        let focus = console.read(cx).editor.read(cx).focus.clone();
        let own = path == database::console_file(&source);
        let title = if own { source.name.clone() } else { path.file_name().unwrap_or_default().to_string_lossy().to_string() };
        self.open_view(ViewTab { key, title: title.into(), icon: "terminal", path: (!own).then(|| path.to_path_buf()), view: console.into(), focus }, window, cx);
    }

    /// Runs from an ordinary SQL file: choose where, and it becomes a console.
    pub fn run_sql_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.active_path(cx).filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("sql"))) else { return };
        let databases = self.databases(cx);
        let items: Vec<Item> = databases.read(cx).connections.iter().map(|c| {
            let (source, path) = (c.source.clone(), path.clone());
            item(glyph("database"), source.name.clone(), source.place(), Self::later(cx, move |w, window, cx| {
                let name = source.name.clone();
                w.databases(cx).update(cx, |d, cx| if d.get(&name).is_some_and(|c| c.schemas.is_empty()) { d.open(&name, cx) });
                w.console_over(source.clone(), &path, None, window, cx)
            }))
        }).collect();
        if items.is_empty() {
            return self.edit_connection(None, window, cx);
        }
        self.pick("Run with", "Filter", vec![], 0, "", 560., fixed(items), window, cx);
    }

    pub fn show_definition(&mut self, connection: &str, table: &Table, window: &mut Window, cx: &mut Context<Self>) {
        let databases = self.databases(cx);
        let Some(answer) = databases.read(cx).definition(connection, table.schema.clone(), table.name.clone()) else { return };
        let (name, packs) = (table.name.clone(), self.project.read(cx).packs.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = answer.await.unwrap_or_else(|_| Err(anyhow::anyhow!("the connection closed")));
            let _ = this.update_in(cx, |this, window, cx| match result {
                Err(error) => this.show_toast(format!("{error:#}"), true, cx),
                Ok(text) => {
                    // Coloured as SQL, but not a file: there is nowhere to save it.
                    let buffer = cx.new(|cx| {
                        let mut b = crate::buffer::Buffer::new(Some(PathBuf::from(format!("/{name}.sql"))), text, Some(&packs), cx);
                        b.read_only = true;
                        b
                    });
                    let editor = cx.new(|cx| Editor::new(buffer, None, Mode::Code, window, cx));
                    let focus = editor.read(cx).focus.clone();
                    this.open_view(ViewTab { key: format!("definition:{name}"), title: format!("{name} definition").into(), icon: "table", path: None, view: editor.into(), focus }, window, cx);
                }
            });
        })
        .detach();
    }

    pub fn query_history(&mut self, connection: &str, console: WeakEntity<Console>, window: &mut Window, cx: &mut Context<Self>) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let ago = |at: u64| match now.saturating_sub(at) {
            s if s < 90 => "just now".to_string(),
            s if s < 5400 => format!("{} min ago", s / 60),
            s if s < 129_600 => format!("{} h ago", s / 3600),
            s => format!("{} days ago", s / 86400),
        };
        let mut list = database::history();
        // This connection first, the others still within reach.
        list.sort_by_key(|r| r.connection != connection);
        let items = list.into_iter().map(|ran| {
            let label = ran.sql.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect::<String>();
            let detail = if ran.connection == connection { String::new() } else { ran.connection.clone() };
            let (console, sql) = (console.clone(), ran.sql.clone());
            let base = item(glyph(if ran.ok { "history" } else { "problems" }), label, detail, move |window, cx| {
                let _ = console.update(cx, |c, cx| {
                    c.insert(&format!("{sql};\n"), cx);
                    let focus = c.editor.read(cx).focus.clone();
                    window.focus(&focus, cx);
                });
            });
            Item { right: ago(ran.at), mono: true, ..base }
        });
        let items: Vec<Item> = items.collect();
        self.pick("Query history", "Search what ran before", vec![], 0, "", 760., fixed(items), window, cx);
    }

    /// Shows a menu from a place that has no window at hand.
    pub fn menu_later(&mut self, at: Point<Pixels>, items: Vec<MenuItem>, cx: &mut Context<Self>) {
        self.waiting_menu = Some((at, items));
        cx.notify();
    }
}
