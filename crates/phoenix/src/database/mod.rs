//! Database tools: connections and their schemas here, the tree in `panel`, tables and consoles in `view`.
pub mod connect;
pub mod panel;
pub mod view;

use crate::project::Project;
use anyhow::{Context as _, Result};
use futures::channel::oneshot;
use gpui::*;
use phoenix_core::lsp::Completion;
use phoenix_db::{Canceller, Column, Link, Session, Source, Table, sql};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

actions!(database, [RunStatement, SubmitChanges, StopStatement, QueryHistory]);

type Job = Box<dyn FnOnce(&mut Result<Session>) + Send>;

/// A connection on a thread of its own. It closes after ten quiet minutes and reopens when needed.
#[derive(Clone)]
pub struct Worker {
    jobs: mpsc::Sender<Job>,
    stop: Arc<Mutex<Option<Canceller>>>,
}

impl Worker {
    pub fn new(source: Source) -> Self {
        let (jobs, inbox) = mpsc::channel::<Job>();
        let stop = Arc::new(Mutex::new(None));
        let handle = stop.clone();
        std::thread::spawn(move || {
            let mut session: Option<Session> = None;
            loop {
                let job = match inbox.recv_timeout(Duration::from_secs(600)) {
                    Ok(job) => job,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        // An open transaction is the user's; everything else can come back later.
                        if session.as_ref().is_some_and(|s| !s.in_transaction) {
                            session = None;
                        }
                        continue;
                    }
                };
                let mut ready = match session.take().filter(|s| !s.is_closed()) {
                    Some(open) => Ok(open),
                    None => Session::open(&source, password(&source).as_deref()),
                };
                if let Ok(open) = &ready {
                    *handle.lock().unwrap() = Some(open.canceller());
                }
                job(&mut ready);
                session = ready.ok();
            }
        });
        Self { jobs, stop }
    }

    pub fn call<T: Send + 'static>(&self, work: impl FnOnce(&mut Session) -> Result<T> + Send + 'static) -> oneshot::Receiver<Result<T>> {
        let (sender, receiver) = oneshot::channel();
        let _ = self.jobs.send(Box::new(move |session| {
            let _ = sender.send(match session {
                Ok(session) => work(session),
                Err(error) => Err(anyhow::anyhow!("{error:#}")),
            });
        }));
        receiver
    }

    pub fn cancel(&self) {
        let stop = self.stop.clone();
        std::thread::spawn(move || {
            if let Some(Err(error)) = stop.lock().unwrap().as_ref().map(Canceller::cancel) {
                log::warn!("cancelling: {error:#}");
            }
        });
    }
}

fn password(source: &Source) -> Option<String> {
    let name = secret_name(source);
    let found = FOUND.lock().unwrap().get(&name).cloned();
    found.or_else(|| phoenix_core::secrets::get(&name))
}

pub fn secret_name(source: &Source) -> String {
    format!("database {}", source.name)
}

#[derive(Default, Clone)]
pub struct Schema {
    pub name: String,
    pub tables: Option<Vec<Table>>,
    pub columns: Option<Arc<BTreeMap<String, Vec<Column>>>>,
    pub links: Option<Arc<Vec<Link>>>,
    pub loading: bool,
}

#[derive(Clone, PartialEq)]
pub enum State {
    Closed,
    Opening,
    Open,
    Failed(String),
}

pub struct Connection {
    pub source: Source,
    pub state: State,
    pub schemas: Vec<Schema>,
    /// Reads schemas. Queries have connections of their own, so neither ever waits for the other.
    inspector: Option<Worker>,
    /// Found in the project and not saved by the user yet.
    pub found: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
struct Saved {
    #[serde(default)]
    connection: Vec<Source>,
}

pub struct Databases {
    pub connections: Vec<Connection>,
    pub project: WeakEntity<Project>,
}

fn file() -> PathBuf {
    phoenix_core::paths::config_dir().join("databases.toml")
}

/// A folder of the user's own scripts, one per connection.
pub fn console_file(source: &Source) -> PathBuf {
    phoenix_core::paths::config_dir().join("consoles").join(format!("{}.sql", source.name.replace(['/', ':'], "-")))
}

impl Databases {
    pub fn new(project: &Entity<Project>, cx: &mut Context<Self>) -> Self {
        let saved: Saved = std::fs::read_to_string(file()).ok().and_then(|t| toml::from_str(&t).map_err(|e| log::warn!("databases.toml: {e}")).ok()).unwrap_or_default();
        let connections = saved.connection.into_iter().map(|s| Connection::new(s, None)).collect();
        let root = project.read(cx).root.clone();
        let mut this = Self { connections, project: project.downgrade() };
        if let Some(root) = root {
            this.discover(root, cx);
        }
        this
    }

    /// Offers the databases a project already names: addresses in .env files, and SQLite files.
    fn discover(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let found = cx.background_executor().spawn(async move { find(&root) }).await;
            let _ = this.update(cx, |this, cx| {
                for (source, password, place) in found {
                    if this.connections.iter().any(|c| c.source.place() == source.place()) {
                        continue;
                    }
                    if let Some(password) = password {
                        FOUND.lock().unwrap().insert(secret_name(&source), password);
                    }
                    this.connections.push(Connection::new(source, Some(place)));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save(&self) {
        let saved = Saved { connection: self.connections.iter().filter(|c| c.found.is_none()).map(|c| c.source.clone()).collect() };
        let _ = std::fs::create_dir_all(phoenix_core::paths::config_dir());
        if let Err(error) = toml::to_string_pretty(&saved).map_err(anyhow::Error::from).and_then(|t| Ok(std::fs::write(file(), t)?)) {
            log::error!("saving connections: {error:#}");
        }
    }

    pub fn put(&mut self, old: Option<&str>, source: Source, password: Option<String>, cx: &mut Context<Self>) -> Result<()> {
        if let Some(password) = password.filter(|p| !p.is_empty()) {
            phoenix_core::secrets::set(&secret_name(&source), &password)?;
        }
        let at = old.and_then(|o| self.connections.iter().position(|c| c.source.name == o));
        match at {
            Some(at) => self.connections[at] = Connection::new(source, None),
            None => self.connections.push(Connection::new(source, None)),
        }
        self.save();
        cx.notify();
        Ok(())
    }

    pub fn remove(&mut self, name: &str, cx: &mut Context<Self>) {
        self.connections.retain(|c| c.source.name != name);
        phoenix_core::secrets::remove(&format!("database {name}"));
        self.save();
        cx.notify();
    }

    pub fn get(&self, name: &str) -> Option<&Connection> {
        self.connections.iter().find(|c| c.source.name == name)
    }

    fn get_mut(&mut self, name: &str) -> Option<&mut Connection> {
        self.connections.iter_mut().find(|c| c.source.name == name)
    }

    /// Connects and lists schemas, and the tables of the first one. Nothing else is read until it is wanted.
    pub fn open(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(connection) = self.get_mut(name) else { return };
        connection.state = State::Opening;
        let worker = Worker::new(connection.source.clone());
        connection.inspector = Some(worker.clone());
        let answer = worker.call(|s| s.schemas());
        let name = name.to_string();
        cx.spawn(async move |this, cx| {
            let result = answer.await.unwrap_or_else(|_| Err(anyhow::anyhow!("the connection closed")));
            let _ = this.update(cx, |this, cx| {
                let Some(connection) = this.get_mut(&name) else { return };
                match result {
                    Ok(schemas) => {
                        connection.state = State::Open;
                        let first = schemas.first().cloned();
                        connection.schemas = schemas.into_iter().map(|name| Schema { name, ..Default::default() }).collect();
                        if let Some(first) = first {
                            this.load(&name, &first, cx);
                        }
                    }
                    Err(error) => connection.state = State::Failed(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn close(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Some(c) = self.get_mut(name) {
            (c.state, c.inspector) = (State::Closed, None);
            c.schemas.clear();
        }
        cx.notify();
    }

    /// Reads one schema: tables first, so they show at once, then columns and links.
    pub fn load(&mut self, name: &str, schema: &str, cx: &mut Context<Self>) {
        let Some(connection) = self.get_mut(name) else { return };
        let Some(worker) = connection.inspector.clone() else { return };
        let Some(entry) = connection.schemas.iter_mut().find(|s| s.name == schema) else { return };
        entry.loading = true;
        let (a, b, c) = (schema.to_string(), schema.to_string(), schema.to_string());
        let tables = worker.call(move |s| s.tables(&a));
        let columns = worker.call(move |s| s.columns(&b));
        let links = worker.call(move |s| s.links(&c));
        let (name, schema) = (name.to_string(), schema.to_string());
        cx.spawn(async move |this, cx| {
            let gone = || Err(anyhow::anyhow!("the connection closed"));
            let tables = tables.await.unwrap_or_else(|_| gone());
            let set = |this: &WeakEntity<Self>, cx: &mut AsyncApp, put: Box<dyn FnOnce(&mut Schema)>| {
                let _ = this.update(cx, |this, cx| {
                    if let Some(entry) = this.get_mut(&name).and_then(|c| c.schemas.iter_mut().find(|s| s.name == schema)) {
                        put(entry);
                    }
                    cx.notify();
                });
            };
            set(&this, cx, Box::new(|s| s.tables = Some(tables.unwrap_or_default())));
            let columns = columns.await.unwrap_or_else(|_| Err(anyhow::anyhow!("closed"))).unwrap_or_default();
            set(&this, cx, Box::new(|s| s.columns = Some(Arc::new(columns))));
            let links = links.await.unwrap_or_else(|_| Err(anyhow::anyhow!("closed"))).unwrap_or_default();
            set(&this, cx, Box::new(|s| {
                s.links = Some(Arc::new(links));
                s.loading = false;
            }));
        })
        .detach();
        cx.notify();
    }

    pub fn definition(&self, name: &str, schema: String, table: String) -> Option<oneshot::Receiver<Result<String>>> {
        Some(self.get(name)?.inspector.as_ref()?.call(move |s| s.definition(&schema, &table)))
    }
}

impl Connection {
    fn new(source: Source, found: Option<String>) -> Self {
        Self { source, state: State::Closed, schemas: Vec::new(), inspector: None, found }
    }

    /// Tables, columns of the tables in the statement, joins along foreign keys, and keywords.
    pub fn complete(&self, text: &str, at: usize) -> Vec<Completion> {
        let statement = sql::statement_at(text, at).map(|r| &text[r]).unwrap_or(text);
        let kind = self.source.kind;
        let word_start = text[..at].rfind(|c: char| !(c.is_alphanumeric() || c == '_')).map_or(0, |i| i + text[i..].chars().next().unwrap().len_utf8());
        let before = text[..word_start].trim_end();
        let item = |label: &str, insert: String, detail: String, icon: u8, sort: String| Completion {
            label: label.into(),
            detail,
            kind: icon,
            filter: label.into(),
            sort,
            insert,
            is_snippet: false,
            replace: None,
            extra: Vec::new(),
            raw: Default::default(),
        };
        let used = sql::tables_in(statement);
        let columns_of = |table: &str| self.schemas.iter().filter_map(|s| s.columns.as_ref()).find_map(|c| c.iter().find(|(n, _)| n.eq_ignore_ascii_case(table)).map(|(_, v)| v.clone()));
        let mut out = Vec::new();
        // After `alias.` only that table's columns, or a schema's tables.
        if let Some(owner) = text[..word_start].strip_suffix('.') {
            let owner = &owner[owner.rfind(|c: char| !(c.is_alphanumeric() || c == '_' || c == '"')).map_or(0, |i| i + 1)..];
            let owner = owner.trim_matches('"');
            if let Some((table, _)) = used.iter().find(|(_, alias)| alias.eq_ignore_ascii_case(owner)) {
                for (i, c) in columns_of(table).unwrap_or_default().into_iter().enumerate() {
                    out.push(item(&c.name, sql::quote_name(kind, &c.name), c.kind.clone(), 5, format!("{i:04}")));
                }
            } else if let Some(schema) = self.schemas.iter().find(|s| s.name.eq_ignore_ascii_case(owner)) {
                out.extend(schema.tables.iter().flatten().map(|t| item(&t.name, sql::quote_name(kind, &t.name), "table".into(), 7, t.name.clone())));
            }
            return out;
        }
        let last = before.rsplit(|c: char| c.is_whitespace() || c == ',' || c == '(').next().unwrap_or("").to_uppercase();
        let wants_table = matches!(last.as_str(), "FROM" | "JOIN" | "INTO" | "UPDATE" | "TABLE");
        if last == "JOIN" {
            // Whole joins, written out from the foreign keys either way round.
            let taken: Vec<&str> = used.iter().map(|u| u.1.as_str()).collect();
            for (table, alias) in &used {
                for link in self.schemas.iter().filter_map(|s| s.links.as_ref()).flat_map(|l| l.iter()) {
                    let (other, mine, theirs) = if link.table.eq_ignore_ascii_case(table) {
                        (&link.to_table, &link.columns, &link.to_columns)
                    } else if link.to_table.eq_ignore_ascii_case(table) {
                        (&link.table, &link.to_columns, &link.columns)
                    } else {
                        continue;
                    };
                    let letter: String = other.split('_').filter_map(|p| p.chars().next()).collect::<String>().to_lowercase();
                    let name = std::iter::once(letter.clone()).chain((2..).map(|n| format!("{letter}{n}"))).find(|n| !taken.contains(&n.as_str()) && !sql::RESERVED.contains(&n.to_uppercase().as_str())).unwrap();
                    let on: Vec<String> = mine.iter().zip(theirs).map(|(m, t)| format!("{name}.{} = {alias}.{}", sql::quote_name(kind, t), sql::quote_name(kind, m))).collect();
                    let insert = format!("{} {name} on {}", sql::quote_name(kind, other), on.join(" and "));
                    out.push(Completion { filter: other.clone(), ..item(&insert.clone(), insert, "by foreign key".into(), 18, format!("!{other}")) });
                }
            }
        }
        if !wants_table {
            for (table, _) in &used {
                for (i, c) in columns_of(table).unwrap_or_default().into_iter().enumerate() {
                    if !out.iter().any(|o: &Completion| o.label == c.name) {
                        out.push(item(&c.name, sql::quote_name(kind, &c.name), format!("{}, {table}", c.kind), 5, format!("a{i:04}")));
                    }
                }
            }
        }
        for (n, schema) in self.schemas.iter().enumerate() {
            for t in schema.tables.iter().flatten() {
                let full = if n == 0 { sql::quote_name(kind, &t.name) } else { format!("{}.{}", sql::quote_name(kind, &schema.name), sql::quote_name(kind, &t.name)) };
                out.push(item(&t.name, full, if t.view { "view".into() } else { "table".into() }, 7, format!("b{n}{}", t.name)));
            }
        }
        if !wants_table {
            let small = !text.chars().any(|c| c.is_uppercase()) || text.contains("select") || text.contains("from");
            let words = sql::RESERVED.iter().copied().chain(["count", "sum", "avg", "min", "max", "coalesce", "now", "cast"]);
            out.extend(words.map(|w| {
                let w = if small { w.to_lowercase() } else { w.to_string() };
                item(&w, w.clone(), String::new(), 14, format!("z{w}"))
            }));
        }
        out
    }
}

/// Passwords read from the project's own files. They are used, never stored.
static FOUND: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

fn find(root: &std::path::Path) -> Vec<(Source, Option<String>, String)> {
    let mut out = Vec::new();
    let mut seen = 0;
    let walk = ignore::WalkBuilder::new(root).max_depth(Some(4)).hidden(false).git_ignore(false).filter_entry(|e| !matches!(e.file_name().to_str(), Some("node_modules" | ".git" | "target" | "vendor" | ".venv"))).build();
    for entry in walk.flatten() {
        seen += 1;
        if seen > 20_000 || out.len() > 8 {
            break;
        }
        let path = entry.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let place = path.strip_prefix(root).unwrap_or(path).to_string_lossy().to_string();
        if name.starts_with(".env") && !name.contains("example") && !name.contains("sample") {
            for line in std::fs::read_to_string(path).unwrap_or_default().lines() {
                let Some((_, value)) = line.split_once('=').filter(|(k, _)| !k.trim_start().starts_with('#')) else { continue };
                if let Ok((source, password)) = Source::from_url(value.trim().trim_matches(['"', '\''])) {
                    out.push((source, password, place.clone()));
                }
            }
        } else if is_sqlite(path) {
            out.push((Source::sqlite(path), None, place));
        }
    }
    out
}

/// Judged by its first bytes, since these files go by many names.
pub fn is_sqlite(path: &std::path::Path) -> bool {
    use std::io::Read;
    let likely = path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_lowercase().as_str(), "db" | "sqlite" | "sqlite3" | "db3"));
    let mut head = [0u8; 16];
    likely && path.is_file() && std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut head)).is_ok() && head.starts_with(b"SQLite format 3")
}

/// What ran, when and where, one JSON object per line, newest last.
#[derive(Serialize, Deserialize, Clone)]
pub struct Ran {
    pub at: u64,
    pub connection: String,
    pub sql: String,
    pub ok: bool,
}

fn history_file() -> PathBuf {
    phoenix_core::paths::config_dir().join("query-history.jsonl")
}

pub fn remember(connection: &str, sql: &str, ok: bool) {
    use std::io::Write;
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let line = serde_json::to_string(&Ran { at, connection: connection.into(), sql: sql.into(), ok }).unwrap_or_default();
    let write = || -> Result<()> {
        let path = history_file();
        std::fs::create_dir_all(path.parent().context("no folder")?)?;
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > 8 << 20) {
            let text = std::fs::read_to_string(&path)?;
            let half = text.len() / 2;
            std::fs::write(&path, &text[text[half..].find('\n').map_or(half, |n| half + n + 1)..])?;
        }
        Ok(writeln!(std::fs::OpenOptions::new().create(true).append(true).open(path)?, "{line}")?)
    };
    if let Err(error) = write() {
        log::warn!("query history: {error:#}");
    }
}

/// Newest first, each statement once.
pub fn history() -> Vec<Ran> {
    let text = std::fs::read_to_string(history_file()).unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    text.lines().rev().filter_map(|l| serde_json::from_str::<Ran>(l).ok()).filter(|r| seen.insert((r.connection.clone(), r.sql.clone()))).take(2000).collect()
}
