//! The window for adding or changing a connection.
use super::Databases;
use crate::editor::{self, Editor, EditorEvent};
use crate::theme::Theme;
use crate::ui::*;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use phoenix_db::{Kind, Session, Source};

pub struct Done;
impl EventEmitter<Done> for Connect {}

pub struct Connect {
    databases: Entity<Databases>,
    old: Option<String>,
    source: Source,
    /// Address, name, host, port, user, password, database, file, ssh.
    fields: [Entity<Editor>; 9],
    note: Option<(bool, String)>,
    busy: bool,
    pub focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

const ADDRESS: usize = 0;
const NAME: usize = 1;
const PASSWORD: usize = 5;
pub const COLORS: [(&str, u32); 5] = [("", 0), ("red", 0xd9534f), ("yellow", 0xd9a441), ("green", 0x4f9d5b), ("blue", 0x4a86d0)];

impl Connect {
    pub fn new(databases: Entity<Databases>, source: Option<Source>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let old = source.as_ref().map(|s| s.name.clone());
        let hints = ["postgres://user:password@host/database", "", "localhost", "", "", if old.is_some() { "unchanged" } else { "" }, "", "/path/to/file.db", "user@host, only if needed"];
        let fields = hints.map(|h| Editor::field(h, window, cx));
        let mut subscriptions = Vec::new();
        for (i, field) in fields.iter().enumerate() {
            subscriptions.push(cx.subscribe_in(field, window, move |this: &mut Self, field, event, window, cx| match event {
                EditorEvent::Changed if i == ADDRESS => {
                    // Pasting an address fills in everything else.
                    if let Ok((source, password)) = Source::from_url(&field.read(cx).text(cx)) {
                        this.fill(source, password, cx);
                    }
                }
                EditorEvent::Confirm => this.save(window, cx),
                EditorEvent::Cancelled => cx.emit(Done),
                _ => {}
            }));
        }
        let mut this = Self { databases, old, source: source.clone().unwrap_or_default(), fields, note: None, busy: false, focus: cx.focus_handle(), _subscriptions: subscriptions };
        this.fill(source.unwrap_or_default(), None, cx);
        this
    }

    fn fill(&mut self, source: Source, password: Option<String>, cx: &mut Context<Self>) {
        let port = if source.port == 0 { String::new() } else { source.port.to_string() };
        let values = [None, Some(source.name.clone()), Some(source.host.clone()), Some(port), Some(source.user.clone()), password, Some(source.database.clone()), Some(source.file.clone()), Some(source.ssh.clone())];
        for (field, value) in self.fields.iter().zip(values) {
            if let Some(value) = value {
                field.update(cx, |f, cx| f.set_value(&value, cx));
            }
        }
        self.source = source;
        cx.notify();
    }

    fn read(&self, cx: &App) -> (Source, Option<String>) {
        let text = |i: usize| self.fields[i].read(cx).text(cx).trim().to_string();
        let mut source = Source { name: text(NAME), host: text(2), port: text(3).parse().unwrap_or(self.source.kind.port()), user: text(4), database: text(6), file: text(7), ssh: text(8), ..self.source.clone() };
        if source.name.is_empty() {
            source.name = match source.kind {
                Kind::Sqlite => source.file.rsplit('/').next().unwrap_or("SQLite").to_string(),
                _ => format!("{}@{}", if source.database.is_empty() { source.kind.name() } else { &source.database }, source.host),
            };
        }
        let password = self.fields[PASSWORD].read(cx).text(cx);
        (source, Some(password).filter(|p| !p.is_empty()))
    }

    fn test(&mut self, cx: &mut Context<Self>) {
        let (source, password) = self.read(cx);
        (self.busy, self.note) = (true, None);
        let known = self.old.clone().and_then(|o| phoenix_core::secrets::get(&format!("database {o}")));
        let work = cx.background_executor().spawn(async move {
            let mut session = Session::open(&source, password.or(known).as_deref())?;
            let reply = session.run(if source.kind == Kind::Sqlite { "select 'SQLite ' || sqlite_version()" } else { "select version()" }, 1)?;
            anyhow::Ok((reply.rows[0][0].clone().unwrap_or_default(), reply.time))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                this.note = Some(match result {
                    Ok((version, time)) => (true, format!("Works. {}, {} ms away.", version.split([',', '(']).next().unwrap_or(&version).trim(), time.as_millis())),
                    Err(error) => (false, format!("{error:#}")),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn save(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let (source, password) = self.read(cx);
        let taken = self.old.as_deref() != Some(&source.name) && self.databases.read(cx).connections.iter().any(|c| c.source.name == source.name && c.found.is_none());
        if taken {
            self.note = Some((false, format!("There is already a connection called {}", source.name)));
            return cx.notify();
        }
        // A new name takes the stored password along.
        let password = password.or_else(|| self.old.clone().filter(|o| *o != source.name).and_then(|o| phoenix_core::secrets::get(&format!("database {o}"))));
        let (old, name) = (self.old.clone(), source.name.clone());
        let result = self.databases.update(cx, |d, cx| {
            d.put(old.as_deref(), source, password, cx)?;
            d.open(&name, cx);
            anyhow::Ok(())
        });
        match result {
            Ok(()) => cx.emit(Done),
            Err(error) => {
                self.note = Some((false, format!("{error:#}")));
                cx.notify();
            }
        }
    }
}

impl Render for Connect {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let row = |label: &str, i: usize| {
            let focused = theme.border;
            div().flex().items_center().gap(px(12.)).child(div().w(px(84.)).flex_none().text_right().text_size(px(12.5)).text_color(theme.muted).child(label.to_string())).child(
                div().flex_1().h(px(29.)).px(px(9.)).flex().items_center().rounded(px(7.)).border_1().border_color(focused).bg(theme.editor).overflow_hidden().child(self.fields[i].clone()),
            )
        };
        let kinds = div().flex().p(px(2.)).gap(px(2.)).rounded(px(8.)).bg(theme.hover).children([Kind::Postgres, Kind::Mysql, Kind::Sqlite].into_iter().enumerate().map(|(i, kind)| {
            let on = self.source.kind == kind;
            div()
                .id(("kind", i))
                .px(px(12.))
                .h(px(25.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(12.5))
                .text_color(if on { theme.text } else { theme.muted })
                .when(on, |d| d.bg(theme.popup).shadow_sm())
                .child(kind.name())
                .on_click(cx.listener(move |this, _, _, cx| {
                    let (mut source, _) = this.read(cx);
                    if source.port == this.source.kind.port() || source.port == 0 {
                        source.port = kind.port();
                    }
                    source.kind = kind;
                    if source.host.is_empty() {
                        source.host = "localhost".into();
                    }
                    source.name = this.fields[NAME].read(cx).text(cx);
                    this.fill(source, None, cx);
                }))
        }));
        let sqlite = self.source.kind == Kind::Sqlite;
        let colors = div().flex().items_center().gap(px(7.)).children(COLORS.into_iter().enumerate().map(|(i, (name, value))| {
            let on = self.source.color == name;
            div()
                .id(("color", i))
                .size(px(17.))
                .rounded_full()
                .cursor_pointer()
                .border_2()
                .border_color(if on { theme.text } else { theme.border })
                .when(!name.is_empty(), |d| d.bg(rgb(value)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.source.color = name.into();
                    cx.notify();
                }))
        }));
        let read_only = self.source.read_only;
        popup(cx)
            .w(px(540.))
            .p(px(20.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &editor::Escape, _, cx| cx.emit(Done)))
            .child(div().pr(px(BUTTONS - 10.)).flex().items_center().child(div().flex_1().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(if self.old.is_some() { "Change connection" } else { "New connection" })).child(kinds))
            .when(!sqlite, |d| d.child(row("Address", ADDRESS)))
            .child(row("Name", NAME))
            .when(sqlite, |d| d.child(row("File", 7)))
            .when(!sqlite, |d| {
                d.child(div().flex().gap(px(8.)).child(div().flex_1().child(row("Host", 2))).child(div().w(px(76.)).h(px(29.)).px(px(9.)).flex().items_center().rounded(px(7.)).border_1().border_color(theme.border).bg(theme.editor).child(self.fields[3].clone())))
                    .child(row("User", 4))
                    .child(row("Password", PASSWORD))
                    .child(row("Database", 6))
                    .child(row("Through SSH", 8))
            })
            .child(
                div()
                    .pl(px(96.))
                    .flex()
                    .items_center()
                    .gap(px(18.))
                    .child(
                        div()
                            .id("read-only")
                            .flex()
                            .flex_1()
                            .items_center()
                            .gap(px(7.))
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .child(checkbox("read-only-box", read_only, cx))
                            .child("Read only")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.source.read_only = !this.source.read_only;
                                cx.notify();
                            })),
                    )
                    .child(div().text_size(px(12.5)).text_color(theme.muted).child("Colour"))
                    .child(colors),
            )
            .children(self.note.clone().map(|(ok, text)| div().pl(px(96.)).text_size(px(12.5)).line_height(px(18.)).text_color(if ok { theme.added } else { theme.error }).child(text)))
            .child(
                div()
                    .pt(px(6.))
                    .flex()
                    .gap(px(8.))
                    .child(button("test", if self.busy { "Testing…" } else { "Test" }, false, cx).on_click(cx.listener(|this, _, _, cx| this.test(cx))))
                    .child(div().flex_1())
                    .child(button("cancel", "Cancel", false, cx).on_click(cx.listener(|_, _, _, cx| cx.emit(Done))))
                    .child(button("save", "Save and open", true, cx).on_click(cx.listener(|this, _, window, cx| this.save(window, cx)))),
            )
    }
}
