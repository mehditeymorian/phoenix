//! Databases behind one small, blocking interface. Values travel as text, as each server writes them.
pub mod sql;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Sqlite,
    Postgres,
    Mysql,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Sqlite => "SQLite",
            Kind::Postgres => "PostgreSQL",
            Kind::Mysql => "MySQL",
        }
    }
    pub fn port(self) -> u16 {
        match self {
            Kind::Sqlite => 0,
            Kind::Postgres => 5432,
            Kind::Mysql => 3306,
        }
    }
}

/// Everything needed to connect, except the password, which is kept elsewhere.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Source {
    pub name: String,
    pub kind: Kind,
    pub file: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub database: String,
    /// The server itself refuses writes on this connection.
    pub read_only: bool,
    /// `user@host` to reach the database through.
    pub ssh: String,
    /// Marks the connection wherever it is used, such as red for production.
    pub color: String,
}

impl Default for Source {
    fn default() -> Self {
        Self { name: String::new(), kind: Kind::Postgres, file: String::new(), host: "localhost".into(), port: 5432, user: String::new(), database: String::new(), read_only: false, ssh: String::new(), color: String::new() }
    }
}

fn decode(text: &str) -> String {
    let (mut out, mut bytes) = (Vec::new(), text.bytes());
    while let Some(b) = bytes.next() {
        let hex = (b == b'%').then(|| [bytes.clone().next(), bytes.clone().nth(1)]).and_then(|p| u8::from_str_radix(&format!("{}{}", p[0]? as char, p[1]? as char), 16).ok());
        if hex.is_some() {
            bytes.nth(1);
        }
        out.push(hex.unwrap_or(b));
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Source {
    pub fn sqlite(path: &std::path::Path) -> Self {
        Self { name: path.file_name().unwrap_or_default().to_string_lossy().into(), kind: Kind::Sqlite, file: path.to_string_lossy().into(), port: 0, host: String::new(), ..Default::default() }
    }

    /// Reads `postgres://user:password@host:5432/name`, giving the password separately.
    pub fn from_url(url: &str) -> Result<(Self, Option<String>)> {
        let (scheme, rest) = url.trim().split_once(':').context("not a database address")?;
        let kind = match scheme {
            "postgres" | "postgresql" => Kind::Postgres,
            "mysql" | "mariadb" => Kind::Mysql,
            "sqlite" | "sqlite3" | "file" => return Ok((Self::sqlite(std::path::Path::new(rest.trim_start_matches("//").split('?').next().unwrap_or(rest))), None)),
            other => bail!("{other} is not supported yet"),
        };
        let rest = rest.trim_start_matches("//").split('?').next().unwrap_or_default();
        let (login, place) = rest.rsplit_once('@').unwrap_or(("", rest));
        let (address, database) = place.split_once('/').unwrap_or((place, ""));
        let (host, port) = address.rsplit_once(':').and_then(|(h, p)| Some((h, p.parse().ok()?))).unwrap_or((address, kind.port()));
        let (user, password) = login.split_once(':').map_or((login, None), |(u, p)| (u, Some(decode(p))));
        let host = if host.is_empty() { "localhost" } else { host };
        let database = decode(database);
        Ok((Self { name: format!("{}@{host}", if database.is_empty() { kind.name() } else { &database }), kind, host: host.into(), port, user: decode(user), database, ..Default::default() }, password))
    }

    /// Shown under the name.
    pub fn place(&self) -> String {
        match self.kind {
            Kind::Sqlite => self.file.clone(),
            _ => format!("{}@{}:{}/{}", self.user, self.host, self.port, self.database),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub schema: String,
    pub name: String,
    pub view: bool,
    /// The server's estimate, which costs nothing to read.
    pub rows: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Column {
    pub name: String,
    pub kind: String,
    pub nullable: bool,
    pub default: Option<String>,
    /// Part of the primary key.
    pub key: bool,
}

/// `table.columns` points at `to_table.to_columns`.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub table: String,
    pub columns: Vec<String>,
    pub to_table: String,
    pub to_columns: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Reply {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    /// There were more rows than asked for.
    pub more: bool,
    pub affected: Option<u64>,
    pub time: Duration,
}

/// Forwards a local port through ssh for as long as it lives.
struct Tunnel(Child);
impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn tunnel(ssh: &str, host: &str, port: u16) -> Result<(Tunnel, u16)> {
    let local = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    let child = Command::new("ssh")
        .args(["-N", "-o", "ExitOnForwardFailure=yes", "-o", "BatchMode=yes", "-o", "ConnectTimeout=8", "-L", &format!("127.0.0.1:{local}:{host}:{port}"), "--", ssh])
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("ssh is not installed")?;
    let mut tunnel = Tunnel(child);
    for _ in 0..100 {
        if std::net::TcpStream::connect(("127.0.0.1", local)).is_ok() {
            return Ok((tunnel, local));
        }
        if tunnel.0.try_wait()?.is_some() {
            let mut text = String::new();
            use std::io::Read;
            if let Some(mut err) = tunnel.0.stderr.take() {
                let _ = err.read_to_string(&mut text);
            }
            bail!("ssh: {}", text.trim());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    bail!("ssh did not connect in time")
}

enum Link2 {
    Sqlite(rusqlite::Connection),
    Postgres(Box<postgres::Client>),
    /// With what it was opened with, to be able to open a second one.
    Mysql(Box<mysql::Conn>, mysql::Opts),
}

/// Stops what a session is doing, from another thread.
pub enum Canceller {
    Sqlite(rusqlite::InterruptHandle),
    Postgres(postgres::CancelToken),
    Mysql(Box<mysql::Opts>, u32),
}

impl Canceller {
    pub fn cancel(&self) -> Result<()> {
        match self {
            Canceller::Sqlite(handle) => handle.interrupt(),
            Canceller::Postgres(token) => token.cancel_query(connector()?)?,
            Canceller::Mysql(opts, id) => {
                use mysql::prelude::Queryable;
                mysql::Conn::new((**opts).clone())?.query_drop(format!("KILL QUERY {id}"))?
            }
        }
        Ok(())
    }
}

pub struct Session {
    pub kind: Kind,
    link: Link2,
    /// The user opened a transaction of their own.
    pub in_transaction: bool,
    _tunnel: Option<Tunnel>,
}

fn connector() -> Result<postgres_native_tls::MakeTlsConnector> {
    // Encrypted when the server offers it. Certificates are not checked, as with sslmode=prefer.
    let tls = native_tls::TlsConnector::builder().danger_accept_invalid_certs(true).danger_accept_invalid_hostnames(true).build()?;
    Ok(postgres_native_tls::MakeTlsConnector::new(tls))
}

/// The server's own words, without the library's wrapping.
fn plain(error: postgres::Error) -> anyhow::Error {
    match error.as_db_error() {
        Some(e) => {
            let extra = [e.detail(), e.hint()].into_iter().flatten().map(|t| format!("\n{t}")).collect::<String>();
            anyhow::anyhow!("{}{extra}", e.message())
        }
        None => {
            let cause = std::error::Error::source(&error).map(|s| s.to_string());
            anyhow::anyhow!("{}", cause.unwrap_or_else(|| error.to_string()))
        }
    }
}

impl Session {
    pub fn open(source: &Source, password: Option<&str>) -> Result<Self> {
        let (guard, host, port) = if source.ssh.is_empty() || source.kind == Kind::Sqlite {
            (None, source.host.clone(), source.port)
        } else {
            let (guard, port) = tunnel(&source.ssh, &source.host, source.port)?;
            (Some(guard), "127.0.0.1".to_string(), port)
        };
        let link = match source.kind {
            Kind::Sqlite => {
                use rusqlite::OpenFlags as F;
                // Never creates a file: a mistyped path should say so.
                let flags = if source.read_only { F::SQLITE_OPEN_READ_ONLY } else { F::SQLITE_OPEN_READ_WRITE };
                let db = rusqlite::Connection::open_with_flags(&source.file, flags | F::SQLITE_OPEN_URI | F::SQLITE_OPEN_NO_MUTEX)?;
                db.busy_timeout(Duration::from_secs(5))?;
                db.query_row("select count(*) from sqlite_master", [], |_| Ok(()))?;
                Link2::Sqlite(db)
            }
            Kind::Postgres => {
                let mut config = postgres::Config::new();
                config.host(&host).port(port).user(&source.user).connect_timeout(Duration::from_secs(8)).application_name("Phoenix").ssl_mode(postgres::config::SslMode::Prefer);
                if !source.database.is_empty() {
                    config.dbname(&source.database);
                }
                if let Some(password) = password {
                    config.password(password);
                }
                let mut client = config.connect(connector()?).map_err(plain)?;
                if source.read_only {
                    client.batch_execute("SET default_transaction_read_only = on").map_err(plain)?;
                }
                Link2::Postgres(Box::new(client))
            }
            Kind::Mysql => {
                use mysql::prelude::Queryable;
                let base = || {
                    mysql::OptsBuilder::new()
                        .ip_or_hostname(Some(host.clone()))
                        .tcp_port(port)
                        .user(Some(source.user.clone()))
                        .pass(password.map(str::to_string))
                        .db_name(Some(source.database.clone()).filter(|d| !d.is_empty()))
                        .prefer_socket(false)
                        .tcp_connect_timeout(Some(Duration::from_secs(8)))
                };
                let tls = mysql::SslOpts::default().with_danger_accept_invalid_certs(true).with_danger_skip_domain_validation(true);
                let mut opts: mysql::Opts = base().ssl_opts(Some(tls)).into();
                let mut conn = match mysql::Conn::new(opts.clone()) {
                    // A server without TLS says so before the password is sent.
                    Err(mysql::Error::DriverError(mysql::DriverError::TlsNotSupported)) => {
                        opts = base().into();
                        mysql::Conn::new(opts.clone())?
                    }
                    other => other?,
                };
                if source.read_only {
                    conn.query_drop("SET SESSION TRANSACTION READ ONLY")?;
                }
                Link2::Mysql(Box::new(conn), opts)
            }
        };
        Ok(Self { kind: source.kind, link, in_transaction: false, _tunnel: guard })
    }

    pub fn canceller(&self) -> Canceller {
        match &self.link {
            Link2::Sqlite(db) => Canceller::Sqlite(db.get_interrupt_handle()),
            Link2::Postgres(client) => Canceller::Postgres(client.cancel_token()),
            Link2::Mysql(conn, opts) => Canceller::Mysql(Box::new(opts.clone()), conn.connection_id()),
        }
    }

    pub fn is_closed(&self) -> bool {
        matches!(&self.link, Link2::Postgres(c) if c.is_closed())
    }

    /// Runs one statement and reads at most `limit` rows, however many there are.
    pub fn run(&mut self, sql: &str, limit: usize) -> Result<Reply> {
        let started = Instant::now();
        let query = sql::is_query(sql);
        let mut reply = match &mut self.link {
            Link2::Sqlite(db) => sqlite_run(db, sql, limit)?,
            Link2::Postgres(client) => postgres_run(client, sql, limit, query, self.in_transaction)?,
            Link2::Mysql(conn, _) => mysql_run(conn, sql, limit, query)?,
        };
        match sql::first_word(sql).as_str() {
            "BEGIN" | "START" => self.in_transaction = true,
            "COMMIT" | "END" | "ROLLBACK" if !sql.to_uppercase().contains(" TO ") => self.in_transaction = false,
            _ => {}
        }
        reply.time = started.elapsed();
        Ok(reply)
    }

    /// Runs changes together: all of them, or none.
    pub fn apply(&mut self, statements: &[String]) -> Result<u64> {
        let own = !self.in_transaction;
        if own {
            self.run("BEGIN", 0)?;
        }
        let mut affected = 0;
        for sql in statements {
            match self.run(sql, 0) {
                // Edits name a row by its key. Anything but one row means it is not that row any more.
                Ok(reply) if reply.affected == Some(1) => affected += 1,
                Ok(reply) => {
                    let _ = own.then(|| self.run("ROLLBACK", 0));
                    bail!("{} rows would change instead of one, so nothing was changed:\n{sql}", reply.affected.unwrap_or(0));
                }
                Err(error) => {
                    let _ = own.then(|| self.run("ROLLBACK", 0));
                    return Err(error);
                }
            }
        }
        if own {
            self.run("COMMIT", 0)?;
        }
        Ok(affected)
    }

    fn list(&mut self, sql: &str) -> Result<Vec<Vec<Option<String>>>> {
        Ok(self.run(sql, 1_000_000)?.rows)
    }

    /// Schemas with the ones people work in first.
    pub fn schemas(&mut self) -> Result<Vec<String>> {
        let sql = match self.kind {
            Kind::Sqlite => return Ok(vec!["main".into()]),
            Kind::Postgres => "select nspname from pg_namespace where nspname !~ '^pg_(toast|temp)' and nspname not in ('pg_catalog', 'information_schema') order by nspname <> 'public', nspname",
            Kind::Mysql => "select schema_name from information_schema.schemata where schema_name not in ('information_schema', 'performance_schema', 'mysql', 'sys') order by schema_name <> ifnull(database(), ''), schema_name",
        };
        Ok(self.list(sql)?.into_iter().filter_map(|r| r.into_iter().next()?).collect())
    }

    pub fn tables(&mut self, schema: &str) -> Result<Vec<Table>> {
        let name = sql::quote_value(self.kind, Some(schema));
        let sql = match self.kind {
            Kind::Sqlite => "select name, type = 'view', null from sqlite_master where type in ('table', 'view') and name not like 'sqlite_%' order by name".to_string(),
            Kind::Postgres => format!("select c.relname, c.relkind in ('v', 'm'), c.reltuples::bigint from pg_class c join pg_namespace n on n.oid = c.relnamespace where n.nspname = {name} and c.relkind in ('r', 'p', 'v', 'm', 'f') and not c.relispartition order by c.relname"),
            Kind::Mysql => format!("select table_name, table_type like '%VIEW', table_rows from information_schema.tables where table_schema = {name} order by table_name"),
        };
        Ok(self
            .list(&sql)?
            .into_iter()
            .filter_map(|r| {
                let view = matches!(r[1].as_deref(), Some("t" | "1" | "true"));
                Some(Table { schema: schema.into(), name: r[0].clone()?, view, rows: r[2].as_ref().and_then(|n| n.parse().ok()).filter(|n| *n >= 0 && !view) })
            })
            .collect())
    }

    /// Every column of a schema in one round trip, by table.
    pub fn columns(&mut self, schema: &str) -> Result<BTreeMap<String, Vec<Column>>> {
        let name = sql::quote_value(self.kind, Some(schema));
        let sql = match self.kind {
            Kind::Sqlite => "select m.name, c.name, c.type, c.\"notnull\" = 0, c.dflt_value, c.pk > 0 from sqlite_master m join pragma_table_xinfo(m.name) c where m.type in ('table', 'view') and m.name not like 'sqlite_%' and c.hidden <> 1 order by m.name, c.cid".to_string(),
            Kind::Postgres => format!("select c.relname, a.attname, format_type(a.atttypid, a.atttypmod), not a.attnotnull, pg_get_expr(d.adbin, d.adrelid), coalesce(a.attnum = any(i.indkey), false) from pg_attribute a join pg_class c on c.oid = a.attrelid join pg_namespace n on n.oid = c.relnamespace left join pg_attrdef d on d.adrelid = a.attrelid and d.adnum = a.attnum left join pg_index i on i.indrelid = c.oid and i.indisprimary where n.nspname = {name} and c.relkind in ('r', 'p', 'v', 'm', 'f') and a.attnum > 0 and not a.attisdropped order by c.relname, a.attnum"),
            Kind::Mysql => format!("select table_name, column_name, column_type, is_nullable = 'YES', column_default, column_key = 'PRI' from information_schema.columns where table_schema = {name} order by table_name, ordinal_position"),
        };
        let mut out: BTreeMap<String, Vec<Column>> = BTreeMap::new();
        for r in self.list(&sql)? {
            let yes = |v: &Option<String>| matches!(v.as_deref(), Some("t" | "1" | "true"));
            let (Some(table), Some(column)) = (r[0].clone(), r[1].clone()) else { continue };
            out.entry(table).or_default().push(Column { name: column, kind: r[2].clone().unwrap_or_default().to_lowercase(), nullable: yes(&r[3]), default: r[4].clone(), key: yes(&r[5]) });
        }
        Ok(out)
    }

    pub fn links(&mut self, schema: &str) -> Result<Vec<Link>> {
        let name = sql::quote_value(self.kind, Some(schema));
        // One row per column pair, grouped here.
        let sql = match self.kind {
            Kind::Sqlite => "select m.name || ':' || f.id, m.name, f.\"from\", f.\"table\", coalesce(f.\"to\", (select name from pragma_table_info(f.\"table\") where pk = 1)) from sqlite_master m join pragma_foreign_key_list(m.name) f where m.type = 'table' order by 1, f.seq".to_string(),
            Kind::Postgres => format!("select k.conname || k.oid, c.relname, a.attname, t.relname, b.attname from pg_constraint k join pg_class c on c.oid = k.conrelid join pg_class t on t.oid = k.confrelid join pg_namespace n on n.oid = c.relnamespace cross join lateral unnest(k.conkey, k.confkey) with ordinality as u(x, y, i) join pg_attribute a on a.attrelid = c.oid and a.attnum = u.x join pg_attribute b on b.attrelid = t.oid and b.attnum = u.y where k.contype = 'f' and n.nspname = {name} order by 1, u.i"),
            Kind::Mysql => format!("select concat(table_name, constraint_name), table_name, column_name, referenced_table_name, referenced_column_name from information_schema.key_column_usage where table_schema = {name} and referenced_table_name is not null order by 1, ordinal_position"),
        };
        let mut out: Vec<(String, Link)> = Vec::new();
        for r in self.list(&sql)? {
            let mut r = r.into_iter().map(Option::unwrap_or_default);
            let [id, table, column, to_table, to_column] = std::array::from_fn(|_| r.next().unwrap_or_default());
            match out.last_mut() {
                Some((last, link)) if *last == id => {
                    link.columns.push(column);
                    link.to_columns.push(to_column);
                }
                _ => out.push((id, Link { table, columns: vec![column], to_table, to_columns: vec![to_column] })),
            }
        }
        Ok(out.into_iter().map(|l| l.1).collect())
    }

    /// The statement that would create a table again.
    pub fn definition(&mut self, schema: &str, table: &str) -> Result<String> {
        let (kind, value) = (self.kind, |t: &str| sql::quote_value(self.kind, Some(t)));
        let first = |rows: Vec<Vec<Option<String>>>, at: usize| rows.into_iter().next().and_then(|r| r.into_iter().nth(at)?);
        match kind {
            Kind::Sqlite => {
                let sql = format!("select group_concat(sql, ';\n\n') from sqlite_master where tbl_name = {} and sql is not null", value(table));
                first(self.list(&sql)?, 0).map(|t| t + ";\n").context("no definition")
            }
            Kind::Mysql => {
                let sql = format!("show create table {}.{}", sql::quote_name(kind, schema), sql::quote_name(kind, table));
                first(self.list(&sql)?, 1).map(|t| t + ";\n").context("no definition")
            }
            Kind::Postgres => {
                let full = format!("{}.{}", sql::quote_name(kind, schema), sql::quote_name(kind, table));
                let oid = format!("{}::regclass", value(&full));
                if let Some(view) = first(self.list(&format!("select pg_get_viewdef(oid, true) from pg_class where oid = {oid} and relkind in ('v', 'm')"))?, 0) {
                    return Ok(format!("create view {full} as\n{view}\n"));
                }
                let columns = self.columns(schema)?.remove(table).unwrap_or_default();
                let mut parts: Vec<String> = columns
                    .iter()
                    .map(|c| {
                        let default = c.default.as_ref().map(|d| format!(" default {d}")).unwrap_or_default();
                        format!("    {} {}{default}{}", sql::quote_name(kind, &c.name), c.kind, if c.nullable { "" } else { " not null" })
                    })
                    .collect();
                let rules = self.list(&format!("select conname, pg_get_constraintdef(oid) from pg_constraint where conrelid = {oid} and contype <> 'n' order by contype desc, conname"))?;
                parts.extend(rules.into_iter().map(|r| format!("    constraint {} {}", sql::quote_name(kind, r[0].as_deref().unwrap_or_default()), r[1].clone().unwrap_or_default())));
                let indexes = self.list(&format!("select pg_get_indexdef(i.indexrelid) from pg_index i where i.indrelid = {oid} and not exists (select 1 from pg_constraint k where k.conindid = i.indexrelid)"))?;
                let indexes: String = indexes.into_iter().filter_map(|r| r.into_iter().next()?).map(|i| format!("\n{i};\n")).collect();
                Ok(format!("create table {full} (\n{}\n);\n{indexes}", parts.join(",\n")))
            }
        }
    }
}

fn sqlite_run(db: &rusqlite::Connection, sql: &str, limit: usize) -> Result<Reply> {
    use rusqlite::types::ValueRef;
    let mut statement = db.prepare(sql)?;
    let columns: Vec<String> = statement.column_names().into_iter().map(str::to_string).collect();
    if columns.is_empty() {
        let affected = statement.execute([])? as u64;
        let counts = matches!(sql::first_word(sql).as_str(), "INSERT" | "UPDATE" | "DELETE" | "REPLACE" | "WITH");
        return Ok(Reply { affected: Some(if counts { affected } else { 0 }), ..Default::default() });
    }
    let (mut rows, mut out, mut more) = (statement.query([])?, Vec::new(), false);
    while let Some(row) = rows.next()? {
        if out.len() == limit {
            more = true;
            break;
        }
        let value = |i: usize| {
            Ok::<_, rusqlite::Error>(match row.get_ref(i)? {
                ValueRef::Null => None,
                ValueRef::Integer(n) => Some(n.to_string()),
                ValueRef::Real(f) => Some(if f.fract() == 0. && f.abs() < 1e15 { format!("{f:.1}") } else { f.to_string() }),
                ValueRef::Text(t) => Some(String::from_utf8_lossy(t).into_owned()),
                ValueRef::Blob(b) => Some(format!("0x{}", b.iter().take(64).map(|b| format!("{b:02x}")).collect::<String>())),
            })
        };
        out.push((0..columns.len()).map(value).collect::<Result<_, _>>()?);
    }
    Ok(Reply { columns, rows: out, more, ..Default::default() })
}

fn postgres_run(client: &mut postgres::Client, sql: &str, limit: usize, query: bool, in_transaction: bool) -> Result<Reply> {
    use postgres::SimpleQueryMessage as M;
    let read = |messages: Vec<M>| {
        let mut reply = Reply::default();
        for message in messages {
            match message {
                M::RowDescription(columns) => reply.columns = columns.iter().map(|c| c.name().to_string()).collect(),
                M::Row(row) => {
                    if reply.columns.is_empty() {
                        reply.columns = row.columns().iter().map(|c| c.name().to_string()).collect();
                    }
                    reply.rows.push((0..row.len()).map(|i| row.get(i).map(str::to_string)).collect());
                }
                M::CommandComplete(n) => reply.affected = Some(n),
                _ => {}
            }
        }
        if !reply.columns.is_empty() {
            reply.affected = None;
        }
        reply
    };
    if !query {
        return client.simple_query(sql).map(read).map_err(plain);
    }
    // A cursor reads only what is shown, and closing it at once leaves nothing open on the server.
    let sql = sql.trim_end().trim_end_matches(';');
    let result = (|| {
        if !in_transaction {
            client.batch_execute("BEGIN")?;
        }
        client.batch_execute(&format!("DECLARE phoenix_rows NO SCROLL CURSOR FOR {sql}"))?;
        let messages = client.simple_query(&format!("FETCH {} FROM phoenix_rows", limit.saturating_add(1)))?;
        client.batch_execute(if in_transaction { "CLOSE phoenix_rows" } else { "CLOSE phoenix_rows; COMMIT" })?;
        Ok(messages)
    })();
    match result {
        Ok(messages) => {
            let mut reply = read(messages);
            reply.affected = None;
            reply.more = reply.rows.len() > limit;
            reply.rows.truncate(limit);
            Ok(reply)
        }
        Err(error) => {
            if !in_transaction {
                let _ = client.batch_execute("ROLLBACK");
            }
            Err(plain(error))
        }
    }
}

fn mysql_run(conn: &mut mysql::Conn, sql: &str, limit: usize, query: bool) -> Result<Reply> {
    use mysql::prelude::Queryable;
    if query {
        conn.query_drop(format!("SET SESSION sql_select_limit = {}", limit.saturating_add(1)))?;
    }
    let result = (|| -> Result<Reply> {
        let mut answer = conn.query_iter(sql)?;
        let columns: Vec<String> = answer.columns().as_ref().iter().map(|c| c.name_str().into_owned()).collect();
        if columns.is_empty() {
            return Ok(Reply { affected: Some(answer.affected_rows()), ..Default::default() });
        }
        let (mut rows, mut more) = (Vec::new(), false);
        for row in answer.by_ref() {
            let row = row?;
            if rows.len() == limit {
                more = true;
                break;
            }
            let value = |v: mysql::Value| match v {
                mysql::Value::NULL => None,
                mysql::Value::Bytes(b) => Some(String::from_utf8(b).unwrap_or_else(|e| format!("0x{}", e.as_bytes().iter().take(64).map(|b| format!("{b:02x}")).collect::<String>()))),
                other => Some(other.as_sql(true).trim_matches('\'').to_string()),
            };
            rows.push(row.unwrap().into_iter().map(value).collect());
        }
        Ok(Reply { columns, rows, more, ..Default::default() })
    })();
    if query {
        conn.query_drop("SET SESSION sql_select_limit = DEFAULT")?;
    }
    result
}

/// One pending change to a table, named by the row's key before the change.
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    Update { key: Vec<(String, Option<String>)>, set: Vec<(String, Option<String>)> },
    Insert(Vec<(String, Option<String>)>),
    Delete { key: Vec<(String, Option<String>)> },
}

impl Edit {
    pub fn sql(&self, kind: Kind, table: &str) -> String {
        let pair = |(name, value): &(String, Option<String>)| format!("{} = {}", sql::quote_name(kind, name), sql::quote_value(kind, value.as_deref()));
        let key = |key: &[(String, Option<String>)]| {
            let one = |k: &(String, Option<String>)| if k.1.is_none() { format!("{} is null", sql::quote_name(kind, &k.0)) } else { pair(k) };
            key.iter().map(one).collect::<Vec<_>>().join(" and ")
        };
        match self {
            Edit::Update { key: k, set } => format!("update {table} set {} where {}", set.iter().map(pair).collect::<Vec<_>>().join(", "), key(k)),
            Edit::Delete { key: k } => format!("delete from {table} where {}", key(k)),
            Edit::Insert(values) if values.is_empty() && kind == Kind::Mysql => format!("insert into {table} () values ()"),
            Edit::Insert(values) if values.is_empty() => format!("insert into {table} default values"),
            Edit::Insert(values) => {
                let (names, values): (Vec<_>, Vec<_>) = values.iter().map(|(n, v)| (sql::quote_name(kind, n), sql::quote_value(kind, v.as_deref()))).unzip();
                format!("insert into {table} ({}) values ({})", names.join(", "), values.join(", "))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_addresses() {
        let (s, p) = Source::from_url("postgres://me:p%40ss@db.example.com:6543/shop?sslmode=require").unwrap();
        assert_eq!((s.kind, s.host.as_str(), s.port, s.user.as_str(), s.database.as_str(), p.as_deref()), (Kind::Postgres, "db.example.com", 6543, "me", "shop", Some("p@ss")));
        let (s, p) = Source::from_url("mysql://root@localhost/app").unwrap();
        assert_eq!((s.port, s.name.as_str(), p), (3306, "app@localhost", None));
        assert_eq!(Source::from_url("sqlite:///tmp/a.db").unwrap().0.file, "/tmp/a.db");
        assert!(Source::from_url("oracle://x").is_err());
    }

    /// The same story on every engine: schema, limits, edits that must hit one row, and read-only.
    fn story(source: Source, password: Option<&str>) {
        let kind = source.kind;
        let mut s = Session::open(&source, password).unwrap();
        for sql in ["drop table if exists orders", "drop table if exists people"] {
            s.run(sql, 0).unwrap();
        }
        s.run("create table people (id integer primary key, name varchar(80) not null, note text default 'x')", 0).unwrap();
        s.run("create table orders (id integer primary key, person_id integer, total numeric(9,2), foreign key (person_id) references people(id))", 0).unwrap();
        for i in 0..30 {
            assert_eq!(s.run(&format!("insert into people (id, name) values ({i}, 'P{i}')"), 0).unwrap().affected, Some(1));
        }
        let reply = s.run("select * from people order by id;", 10).unwrap();
        assert_eq!((reply.columns.clone(), reply.rows.len(), reply.more), (vec!["id".to_string(), "name".into(), "note".into()], 10, true));
        assert!(!s.run("select 1 as one where 1 = 2", 10).unwrap().more);
        let schema = s.schemas().unwrap()[0].clone();
        let tables = s.tables(&schema).unwrap();
        assert!(tables.iter().any(|t| t.name == "people" && !t.view));
        let columns = s.columns(&schema).unwrap();
        assert!(columns["people"][0].key && !columns["people"][1].key && !columns["people"][1].nullable && columns["people"][2].default.is_some());
        assert_eq!(s.links(&schema).unwrap(), [Link { table: "orders".into(), columns: vec!["person_id".into()], to_table: "people".into(), to_columns: vec!["id".into()] }]);
        assert!(s.definition(&schema, "people").unwrap().to_lowercase().contains("primary key"));
        let id = |n: &str| vec![("id".to_string(), Some(n.to_string()))];
        let edits = [
            Edit::Update { key: id("3"), set: vec![("name".into(), Some("O'Brien \\ \"x\"".into())), ("note".into(), None)] },
            Edit::Delete { key: id("4") },
            Edit::Insert(vec![("id".into(), Some("100".into())), ("name".into(), Some("سلام".into()))]),
        ];
        let sql: Vec<String> = edits.iter().map(|e| e.sql(kind, "people")).collect();
        assert_eq!(s.apply(&sql).unwrap(), 3);
        assert_eq!(s.run("select name, note from people where id = 3", 5).unwrap().rows, [[Some("O'Brien \\ \"x\"".to_string()), None]]);
        // A row that is gone cancels the whole batch.
        let bad = [Edit::Update { key: id("5"), set: vec![("name".into(), Some("changed".into()))] }, Edit::Delete { key: id("999") }];
        assert!(s.apply(&bad.iter().map(|e| e.sql(kind, "people")).collect::<Vec<_>>()).is_err());
        assert_eq!(s.run("select name from people where id = 5", 5).unwrap().rows[0][0].as_deref(), Some("P5"));
        // An error leaves the session usable.
        assert!(s.run("select * from nowhere", 5).is_err());
        assert_eq!(s.run("select count(*) from people", 5).unwrap().rows[0][0].as_deref(), Some("30"));
        // The user's own transaction survives queries in between.
        s.run("begin", 0).unwrap();
        s.run("delete from people where id = 7", 0).unwrap();
        s.run("select * from people", 5).unwrap();
        s.run("rollback", 0).unwrap();
        assert_eq!(s.run("select count(*) from people where id = 7", 5).unwrap().rows[0][0].as_deref(), Some("1"));
        let mut only = Session::open(&Source { read_only: true, ..source }, password).unwrap();
        assert!(only.run("delete from people", 0).is_err());
        assert_eq!(only.run("select count(*) from people", 5).unwrap().rows[0][0].as_deref(), Some("30"));
    }

    #[test]
    fn sqlite() {
        let path = std::env::temp_dir().join(format!("phoenix-db-{}.db", std::process::id()));
        std::fs::write(&path, "").unwrap();
        story(Source::sqlite(&path), None);
        let _ = std::fs::remove_file(path);
        assert!(Session::open(&Source::sqlite(std::path::Path::new("/nowhere/x.db")), None).is_err());
    }

    /// Set PHOENIX_TEST_POSTGRES or PHOENIX_TEST_MYSQL to an address of an empty database to run these.
    #[test]
    fn servers() {
        for name in ["PHOENIX_TEST_POSTGRES", "PHOENIX_TEST_MYSQL"] {
            let Ok(url) = std::env::var(name) else { continue };
            let (source, password) = Source::from_url(&url).unwrap();
            story(source.clone(), password.as_deref());
            // Cancelling works from another thread and does not cost the connection.
            let mut s = Session::open(&source, password.as_deref()).unwrap();
            let stop = s.canceller();
            let handle = std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(400)); stop.cancel().unwrap() });
            let started = Instant::now();
            let slow = if source.kind == Kind::Postgres { "select pg_sleep(20)" } else { "select benchmark(2000000000, md5('x'))" };
            let _ = s.run(slow, 5);
            assert!(started.elapsed() < Duration::from_secs(5), "{name}");
            handle.join().unwrap();
            assert_eq!(s.run("select 1", 5).unwrap().rows[0][0].as_deref(), Some("1"));
        }
    }
}
