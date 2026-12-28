//! HTTP Client: requests in plain `.http` files, in the format IntelliJ and VS Code share. `curl` sends them, so
//! proxies, certificates and HTTP/2 work as in a terminal.
mod send;
use crate::kit::{App, Marks, Plugin, count, quoted, ui};
use anyhow::{Result, anyhow, bail};
use regex::{Captures, Regex};
pub use send::{Answer, send};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Request {
    pub name: String,
    pub method: String,
    pub address: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
    /// Lines from 1: where the block starts, where the request line is, and the last one.
    pub from: usize,
    pub line: usize,
    pub to: usize,
    pub follow: bool,
    pub seconds: u32,
}

const METHODS: [&str; 10] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "TRACE", "CONNECT", "GRAPHQL"];

/// Reads a file into its variables and requests, before anything is filled in.
pub fn read(text: &str) -> (Vec<(String, String)>, Vec<Request>) {
    let (mut variables, mut all) = (Vec::new(), Vec::new());
    let fresh = |from: usize| Request { from, to: from, follow: true, seconds: 60, ..Default::default() };
    let mut now = fresh(1);
    // 0: before the request line, 1: address and headers, 2: body.
    let mut part = 0;
    let mut finish = |mut r: Request| {
        if !r.address.is_empty() {
            r.body = r.body.trim_end_matches('\n').to_string();
            if r.name.is_empty() {
                r.name = format!("{} {}", r.method, r.address);
            }
            all.push(r);
        }
    };
    for (i, line) in text.lines().enumerate() {
        let (number, clean) = (i + 1, line.trim());
        if let Some(name) = line.strip_prefix("###") {
            finish(std::mem::replace(&mut now, fresh(number)));
            now.name = name.trim_matches([' ', '#']).to_string();
            part = 0;
            continue;
        }
        if !clean.is_empty() {
            now.to = number;
        }
        if part < 2 && (clean.starts_with('#') || clean.starts_with("//")) {
            let note = clean.trim_start_matches(['#', '/']).trim();
            if let Some(name) = note.strip_prefix("@name") {
                now.name = name.trim_matches([' ', '=']).to_string();
            } else if note.starts_with("@no-redirect") {
                now.follow = false;
            } else if let Some(seconds) = note.strip_prefix("@timeout") {
                now.seconds = seconds.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(60);
            }
            continue;
        }
        match part {
            0 if clean.is_empty() => {}
            0 if clean.starts_with('@') => {
                if let Some((name, value)) = clean[1..].split_once('=') {
                    variables.push((name.trim().to_string(), value.trim().to_string()));
                }
            }
            0 => {
                let (method, rest) = clean.split_once(char::is_whitespace).unwrap_or(("", clean));
                let known = METHODS.contains(&method);
                now.method = if known { method.into() } else { "GET".into() };
                let address = if known { rest.trim() } else { clean };
                now.address = address.rsplit_once(" HTTP/").map_or(address, |a| a.0).trim().to_string();
                now.line = number;
                part = 1;
            }
            1 if clean.is_empty() => part = 2,
            // The address may go on over several lines.
            1 if now.headers.is_empty() && line.starts_with([' ', '\t']) && (clean.starts_with(['?', '&', '/'])) => now.address.push_str(clean),
            1 => {
                if let Some((name, value)) = clean.split_once(':') {
                    now.headers.push((name.trim().to_string(), value.trim().to_string()));
                }
            }
            _ => {
                now.body.push_str(line);
                now.body.push('\n');
            }
        }
    }
    finish(now);
    (variables, all)
}

/// What an earlier request with a name got back, for `{{login.response.body.$.token}}`.
type Past = BTreeMap<String, (Request, Answer)>;

struct Scope<'a> {
    file: BTreeMap<String, String>,
    environment: &'a BTreeMap<String, String>,
    folder: PathBuf,
    root: PathBuf,
    past: &'a Past,
}

impl Scope<'_> {
    fn value(&self, name: &str, depth: usize) -> Result<String, String> {
        if depth > 10 {
            return Err(format!("{name} refers to itself"));
        }
        if let Some(own) = self.file.get(name).or_else(|| self.environment.get(name)) {
            return self.fill(own, depth + 1);
        }
        let mut parts = name.split_whitespace();
        let argument = |p: &mut std::str::SplitWhitespace| p.next().unwrap_or_default().trim_matches(['"', '\'']).to_string();
        let now = crate::text::now();
        match parts.next().unwrap_or_default() {
            "$uuid" | "$guid" | "$random.uuid" => return crate::text::uuid(None).map_err(|e| e.to_string()),
            "$timestamp" => return Ok(now.as_secs().to_string()),
            "$isoTimestamp" | "$datetime" => return Ok(crate::text::iso(now.as_secs() as i64)),
            "$randomInt" => {
                let from: u64 = argument(&mut parts).parse().unwrap_or(0);
                let to: u64 = argument(&mut parts).parse().unwrap_or(1000);
                return Ok((from + now.subsec_nanos() as u64 * 2_654_435_761 % (to.saturating_sub(from)).max(1)).to_string());
            }
            "$processEnv" => { let key = argument(&mut parts); return std::env::var(&key).map_err(|_| format!("{key} is not set in Phoenix's environment")) }
            "$dotenv" => {
                let key = argument(&mut parts);
                // The nearest file wins, up to the project's folder.
                let mut folder = Some(self.folder.as_path());
                while let Some(at) = folder.filter(|f| f.starts_with(&self.root)) {
                    let text = std::fs::read_to_string(at.join(".env")).unwrap_or_default();
                    if let Some(entry) = crate::env::read(&text).entries.into_iter().rev().find(|e| e.key == key) {
                        return Ok(entry.value);
                    }
                    folder = at.parent();
                }
                return Err(format!("no .env file sets {key}"));
            }
            _ => {}
        }
        if let Some((request, rest)) = name.split_once(".response.") {
            let (_, answer) = self.past.get(request).ok_or_else(|| format!("send {request} first: {name} comes from its answer"))?;
            if let Some(header) = rest.strip_prefix("headers.") {
                return answer.headers.iter().find(|h| h.0.eq_ignore_ascii_case(header)).map(|h| h.1.clone()).ok_or_else(|| format!("the answer to {request} has no {header}"));
            }
            let path = rest.strip_prefix("body.").unwrap_or(rest).trim_start_matches("body");
            let body = answer.text().ok_or_else(|| format!("the answer to {request} is not text"))?;
            if path.is_empty() || path == "*" {
                return Ok(body);
            }
            let root = crate::json::parse(&body).map_err(|_| format!("the answer to {request} is not JSON"))?;
            let found = crate::json::query(&root, path)?;
            let node = found.first().ok_or_else(|| format!("the answer to {request} has no {path}"))?.1;
            return Ok(match &node.kind { crate::json::Kind::Text(t) => t.clone(), _ => crate::json::write(node, &body) });
        }
        Err(format!("{name} is not set"))
    }

    fn fill(&self, text: &str, depth: usize) -> Result<String, String> {
        static HOLE: OnceLock<Regex> = OnceLock::new();
        let mut wrong = None;
        let out = HOLE.get_or_init(|| Regex::new(r"\{\{\s*(.+?)\s*\}\}").unwrap()).replace_all(text, |c: &Captures| {
            self.value(&c[1], depth).unwrap_or_else(|e| { wrong.get_or_insert(e); String::new() })
        });
        match wrong { Some(e) => Err(e), None => Ok(out.into_owned()) }
    }

    fn request(&self, r: &Request) -> Result<Request, String> {
        let mut r = r.clone();
        r.address = self.fill(&r.address, 0)?;
        for h in &mut r.headers {
            h.1 = self.fill(&h.1, 0)?;
        }
        // `< file` sends a file as it is, `<@ file` fills in variables first.
        let mut body = String::new();
        for line in r.body.split('\n') {
            match line.strip_prefix('<').filter(|l| l.starts_with([' ', '@'])) {
                Some(rest) => {
                    let (fill, name) = match rest.strip_prefix('@') { Some(n) => (true, n), None => (false, rest) };
                    let path = self.folder.join(self.fill(name.trim(), 0)?);
                    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                    body.push_str(&if fill { self.fill(&text, 0)? } else { text });
                }
                None => body.push_str(&self.fill(line, 0)?),
            }
            body.push('\n');
        }
        body.pop();
        r.body = body;
        let header = |r: &Request, name: &str| r.headers.iter().find(|h| h.0.eq_ignore_ascii_case(name)).map(|h| h.1.clone());
        if r.method == "GRAPHQL" || header(&r, "x-request-type").is_some_and(|t| t.eq_ignore_ascii_case("graphql")) {
            let (query, variables) = match r.body.rsplit_once("\n\n") {
                Some((q, v)) if v.trim_start().starts_with('{') && crate::json::parse(v).is_ok() => (q, v),
                _ => (r.body.as_str(), "{}"),
            };
            r.body = format!("{{\"query\":{},\"variables\":{}}}", crate::json::quote(query.trim()), crate::json::minify(variables).unwrap_or("{}".into()));
            r.method = "POST".into();
            r.headers.retain(|h| !h.0.eq_ignore_ascii_case("x-request-type"));
            if header(&r, "content-type").is_none() {
                r.headers.push(("Content-Type".into(), "application/json".into()));
            }
        }
        if header(&r, "content-type").is_some_and(|t| t.contains("x-www-form-urlencoded")) {
            r.body = r.body.lines().map(str::trim).collect();
        } else if header(&r, "content-type").is_some_and(|t| t.contains("multipart/")) {
            r.body = r.body.replace('\n', "\r\n");
        }
        // `Basic name password` is easier to write than Base64.
        for h in &mut r.headers {
            let parts: Vec<&str> = h.1.split_whitespace().collect();
            if h.0.eq_ignore_ascii_case("authorization") && let ["Basic", name, password] = parts[..] {
                use base64::Engine as _;
                h.1 = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{name}:{password}")));
            }
        }
        if !r.address.contains("://") {
            let host = header(&r, "host").filter(|_| r.address.starts_with('/')).unwrap_or_default();
            let local = |h: &str| h.starts_with("localhost") || h.starts_with("127.") || h.starts_with('[');
            let whole = format!("{host}{}", r.address);
            r.address = format!("{}://{whole}", if local(&whole) { "http" } else { "https" });
        }
        r.address = r.address.replace(' ', "%20");
        Ok(r)
    }
}

pub fn as_curl(r: &Request) -> String {
    let mut out = format!("curl {}{}", if r.method == "GET" { String::new() } else { format!("-X {} ", r.method) }, quoted(&r.address));
    if r.follow { out.push_str(" -L") }
    for (name, value) in &r.headers {
        out.push_str(&format!(" \\\n  -H {}", quoted(&format!("{name}: {value}"))));
    }
    if !r.body.is_empty() {
        out.push_str(&format!(" \\\n  --data-raw {}", quoted(&r.body)));
    }
    out
}

/// Splits a command the way a shell does.
fn shell_words(text: &str) -> Vec<String> {
    let (mut out, mut word, mut open, mut some) = (Vec::new(), String::new(), None, false);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (open, c) {
            (Some('\''), '\'') | (Some('"'), '"') => open = None,
            (Some('$'), '\'') => open = None,
            (Some('$'), '\\') => match chars.next() { Some('n') => word.push('\n'), Some('t') => word.push('\t'), Some('r') => word.push('\r'), Some(c) => word.push(c), None => {} },
            (Some('"'), '\\') if matches!(chars.peek(), Some('"' | '\\' | '$' | '`')) => word.extend(chars.next()),
            (Some(_), c) => word.push(c),
            (None, '$') if chars.peek() == Some(&'\'') => { chars.next(); open = Some('$'); some = true }
            (None, '\'' | '"') => { open = Some(c); some = true }
            (None, '\\') => match chars.next() { Some('\n') | None => {} Some(c) => { word.push(c); some = true } },
            (None, c) if c.is_whitespace() => if some { out.push(std::mem::take(&mut word)); some = false },
            (None, c) => { word.push(c); some = true }
        }
    }
    if some { out.push(word) }
    out
}

/// A `curl` command, as browsers copy it, as text for a `.http` file.
pub fn from_curl(command: &str) -> Result<String> {
    let words = shell_words(command);
    if words.first().is_none_or(|w| w != "curl" && !w.ends_with("/curl")) {
        bail!("the clipboard holds no curl command");
    }
    let (mut method, mut address, mut headers, mut body) = (String::new(), String::new(), Vec::new(), Vec::new());
    let mut get = false;
    let mut words = words.into_iter().skip(1);
    while let Some(word) = words.next() {
        let (flag, joined) = match word.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
            _ if word.starts_with('-') && !word.starts_with("--") && word.len() > 2 && "XHdubAeF".contains(&word[1..2]) => (word[..2].to_string(), Some(word[2..].to_string())),
            _ => (word.clone(), None),
        };
        let mut next = || joined.clone().or_else(|| words.next()).unwrap_or_default();
        match flag.as_str() {
            "-X" | "--request" => method = next(),
            "-H" | "--header" => headers.push(next()),
            "-d" | "--data" | "--data-raw" | "--data-binary" | "--data-ascii" => body.push(next()),
            "--data-urlencode" => body.push(next()),
            "--json" => { body.push(next()); headers.extend(["Content-Type: application/json".into(), "Accept: application/json".into()]) }
            "-u" | "--user" => { let who = next(); headers.push(format!("Authorization: Basic {}", who.replacen(':', " ", 1))) }
            "-b" | "--cookie" => headers.push(format!("Cookie: {}", next())),
            "-A" | "--user-agent" => headers.push(format!("User-Agent: {}", next())),
            "-e" | "--referer" => headers.push(format!("Referer: {}", next())),
            "--url" => address = next(),
            "-G" | "--get" => get = true,
            "-I" | "--head" => method = "HEAD".into(),
            "-o" | "--output" | "--connect-timeout" | "-m" | "--max-time" | "-x" | "--proxy" | "--cacert" | "--cert" | "--key" | "-w" | "--write-out" => { next(); }
            "-F" | "--form" => bail!("forms with files are not read from curl yet"),
            f if f.starts_with('-') => {}
            _ => address = word,
        }
    }
    if address.is_empty() { bail!("this curl command has no address") }
    let mut data = body.join("&");
    if get {
        address += &format!("{}{data}", if address.contains('?') { "&" } else { "?" });
        data.clear();
    }
    if method.is_empty() {
        method = if data.is_empty() { "GET".into() } else { "POST".into() };
    }
    if !data.is_empty() && !headers.iter().any(|h| h.to_lowercase().starts_with("content-type")) {
        headers.push("Content-Type: application/x-www-form-urlencoded".into());
    }
    let mut out = format!("{method} {address}\n");
    headers.iter().for_each(|h| out += &format!("{h}\n"));
    if !data.is_empty() {
        let laid = crate::json::parse(&data).ok().and_then(|_| crate::json::format(&data, "  ").ok()).unwrap_or(data);
        out += &format!("\n{laid}\n");
    }
    Ok(out)
}

/// `http-client.env.json`, with the private file on top, as IntelliJ reads them.
fn environments(folder: &Path, root: &Path) -> BTreeMap<String, BTreeMap<String, String>> {
    let mut all: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for name in ["http-client.env.json", "http-client.private.env.json"] {
        let Some(text) = folder.ancestors().take_while(|f| f.starts_with(root)).find_map(|f| std::fs::read_to_string(f.join(name)).ok()) else { continue };
        let Ok(crate::json::Node { kind: crate::json::Kind::Map(sets), .. }) = crate::json::parse(&text) else { continue };
        for (set, _, node) in sets {
            let own = all.entry(set).or_default();
            if let crate::json::Kind::Map(values) = node.kind {
                own.extend(values.into_iter().map(|(k, _, v)| (k, match v.kind { crate::json::Kind::Text(t) => t, _ => crate::json::write(&v, &text) })));
            }
        }
    }
    // `$shared` holds in every environment.
    if let Some(shared) = all.remove("$shared") {
        for set in all.values_mut() {
            shared.iter().for_each(|(k, v)| { set.entry(k.clone()).or_insert(v.clone()); });
        }
    }
    all
}

struct Done {
    path: String,
    request: Request,
    result: Result<Answer, String>,
}

#[derive(Default)]
pub struct Http {
    environment: String,
    past: Past,
    done: Vec<Done>,
    shown: usize,
    view: String,
    /// The file and line whose answer is awaited, and what should follow it.
    waiting: Option<(String, Request)>,
    queue: Vec<(String, Request)>,
    turn: u64,
    stop: Option<std::sync::Arc<std::sync::atomic::AtomicU32>>,
}

impl Http {
    fn scope_of(&self, app: &App, path: &str) -> (PathBuf, PathBuf) {
        let root = app.root.clone().unwrap_or_default();
        let full = root.join(path);
        let folder = full.parent().map(Path::to_path_buf).unwrap_or_default();
        // Outside the project the file's own folder is all there is.
        let root = if folder.starts_with(&root) && !root.as_os_str().is_empty() { root } else { folder.clone() };
        (folder, root)
    }

    fn fill(&self, app: &mut App, path: &str, request: &Request) -> Result<Request> {
        let text = app.text(Some(path))?;
        let (folder, root) = self.scope_of(app, path);
        let sets = environments(&folder, &root);
        let empty = BTreeMap::new();
        let scope = Scope { file: read(&text).0.into_iter().collect(), environment: sets.get(&self.environment).unwrap_or(&empty), folder, root, past: &self.past };
        scope.request(request).map_err(|e| {
            let hint = if self.environment.is_empty() && !sets.is_empty() { format!(". Choose an environment: {}", sets.keys().cloned().collect::<Vec<_>>().join(", ")) } else { String::new() };
            anyhow!("{}: {e}{hint}", request.name)
        })
    }

    fn send_next(&mut self, app: &mut App) -> Result<()> {
        if self.waiting.is_some() || self.queue.is_empty() {
            return Ok(());
        }
        let (path, request) = self.queue.remove(0);
        let filled = match self.fill(app, &path, &request) {
            Ok(filled) => filled,
            Err(error) => {
                self.queue.clear();
                return Err(error);
            }
        };
        self.turn += 1;
        let turn = self.turn;
        let child = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        self.stop = Some(child.clone());
        self.waiting = Some((path, Request { name: request.name, line: request.line, ..filled.clone() }));
        app.reveal("answer");
        app.show(self, "answer")?;
        app.work(move || match send(&filled, &child) {
            Ok(answer) => json!({ "turn": turn, "answer": answer.to_json() }),
            Err(error) => json!({ "turn": turn, "error": error.to_string() }),
        });
        Ok(())
    }

    fn mark(&self, app: &mut App, path: &str) -> Result<()> {
        if !is_http(path) {
            return Ok(());
        }
        let text = app.text(Some(path))?;
        let (_, requests) = read(&text);
        let mut marks = Marks::default();
        static HOLE: OnceLock<Regex> = OnceLock::new();
        let hole = HOLE.get_or_init(|| Regex::new(r"\{\{.+?\}\}").unwrap());
        for (i, line) in text.lines().enumerate() {
            let number = i + 1;
            let own = requests.iter().find(|r| r.from <= number && number <= r.to);
            let start = line.len() - line.trim_start().len();
            if line.starts_with("###") {
                marks.color(number, 0..line.len(), "heading");
                continue;
            }
            let in_body = own.is_some_and(|r| number > r.line + r.headers.len() && !r.body.is_empty() && text.lines().skip(r.line).take(number - r.line - 1).any(|l| l.trim().is_empty()));
            if !in_body && (line[start..].starts_with('#') || line[start..].starts_with("//")) {
                marks.color(number, 0..line.len(), "comment");
            } else if own.is_some_and(|r| r.line == number) {
                let end = line[start..].find(' ').map_or(line.len(), |e| start + e);
                let has = METHODS.contains(&&line[start..end]);
                if has { marks.color(number, start..end, "keyword") }
                marks.color(number, if has { end } else { start }..line.len(), "link");
                marks.run(number, "send", format!("Send {}", own.map_or("", |r| r.name.as_str())));
            } else if !in_body && line[start..].starts_with('@') {
                let end = line.find('=').unwrap_or(line.len());
                marks.color(number, start..end, "variable");
                marks.color(number, (end + 1).min(line.len())..line.len(), "string");
            } else if !in_body && own.is_some_and(|r| number > r.line) {
                if let Some(colon) = line.find(':') { marks.color(number, start..colon, "attribute") }
            } else if in_body {
                static PART: OnceLock<Regex> = OnceLock::new();
                for m in PART.get_or_init(|| Regex::new(r#"("(?:[^"\\]|\\.)*")(\s*:)?|\b(true|false|null)\b|-?\b\d+(?:\.\d+)?\b"#).unwrap()).captures_iter(line) {
                    let all = m.get(1).or(m.get(0)).unwrap().range();
                    marks.color(number, all, if m.get(2).is_some() { "field" } else if m.get(1).is_some() { "string" } else if m.get(3).is_some() { "constant" } else { "number" });
                }
            }
            for h in hole.find_iter(line) {
                marks.color(number, h.range(), "constant");
            }
        }
        for d in self.done.iter().filter(|d| d.path == path).rev() {
            // Beside each request, how it went last. The newest is met first.
            if let Some(r) = requests.iter().find(|r| r.name == d.request.name) && !self.done.iter().rev().take_while(|e| !std::ptr::eq(*e, d)).any(|e| e.path == path && e.request.name == r.name) {
                marks.note(r.line, match &d.result { Ok(a) => format!("{} in {}", a.status, a.took()), Err(_) => "no answer".into() });
            }
        }
        app.decorate(path, marks);
        Ok(())
    }
}

fn is_http(path: &str) -> bool {
    path.ends_with(".http") || path.ends_with(".rest")
}

fn size(bytes: usize) -> String {
    match bytes { 0..=1023 => format!("{bytes} B"), 1024..=1_048_575 => format!("{:.1} KB", bytes as f64 / 1024.), _ => format!("{:.1} MB", bytes as f64 / 1_048_576.) }
}

impl Plugin for Http {
    fn event(&mut self, app: &mut App, _: &str, path: &str) -> Result<()> {
        self.mark(app, path)
    }

    fn command(&mut self, app: &mut App, id: &str, context: &Value) -> Result<()> {
        if id == "new" {
            return app.scratch("http", "@host = https://httpbin.org\n\n### Read something\nGET {{host}}/get?name=phoenix\nAccept: application/json\n\n### Send something\n# @name create\nPOST {{host}}/post\nContent-Type: application/json\n\n{\n  \"id\": \"{{$uuid}}\"\n}\n\n### Use what came back\nGET {{host}}/anything/{{create.response.body.$.json.id}}\n");
        }
        let path = context["path"].as_str().filter(|p| is_http(p)).ok_or_else(|| anyhow!("open a .http file first"))?.to_string();
        if id == "paste" {
            let text = app.paste()?;
            let request = from_curl(&text)?;
            let old = app.text(Some(&path))?;
            let glue = if old.trim().is_empty() { "" } else if old.ends_with('\n') { "\n###\n" } else { "\n\n###\n" };
            app.set_text(Some(&path), &old, &format!("{old}{glue}{request}"))?;
            return app.open(&path, Some(format!("{old}{glue}").matches('\n').count() + 1));
        }
        let text = app.text(Some(&path))?;
        let requests = read(&text).1;
        let line = context["line"].as_u64().unwrap_or(1) as usize;
        let here = || requests.iter().rev().find(|r| r.from <= line).or(requests.first()).cloned().ok_or_else(|| anyhow!("there is no request in this file"));
        match id {
            "send" => self.queue.push((path, here()?)),
            "all" => self.queue.extend(requests.into_iter().map(|r| (path.clone(), r))),
            "curl" => {
                let filled = self.fill(app, &path, &here()?)?;
                app.copy(&as_curl(&filled))?;
                app.say("Copied, with every variable filled in");
            }
            "environment" => {
                let (folder, root) = self.scope_of(app, &path);
                let sets = environments(&folder, &root);
                if sets.is_empty() { bail!("there is no http-client.env.json beside this file or above it") }
                let mut shown: Vec<_> = sets.iter().map(|(k, v)| (k.clone(), count(v.len(), "variable"))).collect();
                shown.push(("None".into(), String::new()));
                if let Some(i) = app.pick("Environment for requests", &shown)? {
                    self.environment = if i < sets.len() { shown[i].0.clone() } else { String::new() };
                    app.status(&if self.environment.is_empty() { String::new() } else { format!("HTTP: {}", self.environment) });
                }
            }
            _ => {}
        }
        self.send_next(app)
    }

    fn done(&mut self, app: &mut App, answer: Value) -> Result<()> {
        if answer["turn"] != self.turn {
            return Ok(());
        }
        let Some((path, request)) = self.waiting.take() else { return Ok(()) };
        let result = match answer["error"].as_str() { Some(e) => Err(e.to_string()), None => Ok(Answer::from_json(&answer["answer"])) };
        match &result {
            Ok(a) => { self.past.insert(request.name.clone(), (request.clone(), a.clone())); }
            Err(_) => self.queue.clear(),
        }
        self.done.insert(0, Done { path: path.clone(), request, result });
        // Answers can be large, and they live in memory only.
        self.done.truncate(20);
        self.shown = 0;
        app.show(self, "answer")?;
        let _ = self.mark(app, &path);
        self.send_next(app)
    }

    fn panel(&mut self, _: &mut App, _: &str) -> Result<Value> {
        let mut out = Vec::new();
        if let Some((_, r)) = &self.waiting {
            out.push(ui::heading(r.name.clone()));
            out.push(ui::bar(vec![ui::muted(format!("Waiting for {}", r.address.split('/').nth(2).unwrap_or_default())), ui::button("Stop", "stop", Value::Null)]));
            return Ok(ui::column(out));
        }
        let Some(done) = self.done.get(self.shown) else {
            return Ok(ui::column(vec![ui::muted("Open a .http file and click the green mark beside a request."), ui::button("Try an example", "example", Value::Null)]));
        };
        out.push(ui::heading(done.request.name.clone()));
        match &done.result {
            Err(error) => out.push(ui::tone(ui::text(error.clone()), "bad")),
            Ok(a) => {
                let tone = match a.status { 200..=299 => "good", 300..=399 => "waiting", _ => "bad" };
                out.push(ui::bar(vec![ui::tone(ui::text(format!("{} {}", a.status, a.reason)), tone), ui::muted(format!("{}   {}", a.took(), size(a.body.len())))]));
                let view = if self.view.is_empty() { "body" } else { &self.view };
                let tab = |name: &str, label: String| if name == view { ui::primary(label, "view", name.into()) } else { ui::button(label, "view", name.into()) };
                out.push(ui::bar(vec![tab("body", "Body".into()), tab("headers", "Headers".into()), tab("sent", "Sent".into()), ui::button("Open", "file", Value::Null), ui::button("Copy", "copy", Value::Null)]));
                match view {
                    "headers" => out.push(ui::table(&["Header", "Value"], a.headers.iter().map(|h| vec![h.0.clone(), h.1.clone()]).collect())),
                    "sent" => out.push(ui::code(as_curl(&done.request), "shell")),
                    _ => match a.pretty() {
                        None => out.push(ui::muted(format!("{} of {}. Open it as a file to save it.", size(a.body.len()), a.kind()))),
                        Some((text, _)) if text.is_empty() => out.push(ui::muted("The answer has no body.")),
                        Some((text, language)) => {
                            let lines: Vec<&str> = text.lines().collect();
                            let short: String = lines.iter().take(600).map(|l| l.chars().take(400).collect::<String>() + "\n").collect();
                            out.push(ui::code(short, language));
                            if lines.len() > 600 { out.push(ui::muted(format!("{} more lines. Open it as a file to see them.", lines.len() - 600))) }
                        }
                    },
                }
            }
        }
        if self.done.len() > 1 {
            out.push(ui::heading("Before"));
            for (i, d) in self.done.iter().enumerate().filter(|d| d.0 != self.shown) {
                let (detail, tone) = match &d.result { Ok(a) => (format!("{}  {}", a.status, a.took()), if a.status < 400 { "good" } else { "bad" }), Err(_) => ("no answer".into(), "bad") };
                out.push(ui::tone(ui::row(d.request.name.clone(), detail, "history", "past", json!(i)), tone));
            }
        }
        Ok(ui::column(out))
    }

    fn action(&mut self, app: &mut App, name: &str, value: &Value) -> Result<()> {
        match name {
            "view" => self.view = value.as_str().unwrap_or_default().into(),
            "past" => self.shown = value.as_u64().unwrap_or(0) as usize,
            "example" => return self.command(app, "new", &Value::Null),
            "stop" => {
                self.turn += 1;
                self.queue.clear();
                self.waiting = None;
                if let Some(pid) = self.stop.take().map(|s| s.load(std::sync::atomic::Ordering::Relaxed)).filter(|p| *p > 0) {
                    let _ = std::process::Command::new("kill").arg(pid.to_string()).status();
                }
            }
            "copy" | "file" => {
                let Some(Done { result: Ok(a), .. }) = self.done.get(self.shown) else { return Ok(()) };
                match (a.pretty(), name) {
                    (Some((text, _)), "copy") => { app.copy(&text)?; app.say("Copied") }
                    (Some((text, language)), _) => app.scratch(match language { "" => "txt", "shell" => "sh", l => l }, &text)?,
                    (None, "copy") => bail!("this answer is not text"),
                    (None, _) => {
                        let extension: String = a.kind().split([';', '+']).next().unwrap_or_default().rsplit('/').next().unwrap_or("bin").chars().filter(char::is_ascii_alphanumeric).collect();
                        let path = std::env::temp_dir().join(format!("phoenix-answer-{}.{extension}", self.turn));
                        std::fs::write(&path, &a.body)?;
                        app.open(&path.to_string_lossy(), None)?;
                    }
                }
                return Ok(());
            }
            _ => {}
        }
        app.show(self, "answer")
    }

    fn complete(&mut self, app: &mut App, context: &Value) -> Result<Vec<Value>> {
        let before = context["before"].as_str().unwrap_or_default();
        let path = context["path"].as_str().unwrap_or_default().to_string();
        if !is_http(&path) {
            return Ok(Vec::new());
        }
        let item = |label: &str, detail: &str| json!({ "label": label, "detail": detail });
        if before.rfind("{{").is_some_and(|i| !before[i..].contains("}}")) {
            let (folder, root) = self.scope_of(app, &path);
            let text = app.text(Some(&path))?;
            let mut out: Vec<Value> = read(&text).0.iter().map(|v| item(&v.0, &v.1)).collect();
            out.extend(environments(&folder, &root).get(&self.environment).into_iter().flatten().map(|v| item(v.0, &self.environment)));
            out.extend(["$uuid", "$timestamp", "$isoTimestamp", "$randomInt", "$dotenv", "$processEnv"].iter().map(|n| item(n, "")));
            return Ok(out);
        }
        const HEADERS: [&str; 14] = ["Accept", "Accept-Language", "Authorization", "Cache-Control", "Content-Type", "Cookie", "Host", "If-Match", "If-None-Match", "Idempotency-Key", "Origin", "Referer", "User-Agent", "X-Request-Id"];
        const KINDS: [&str; 7] = ["application/json", "application/x-www-form-urlencoded", "application/xml", "multipart/form-data", "text/html", "text/plain", "application/octet-stream"];
        Ok(match before.split_once(':') {
            None if before.trim().is_empty() || METHODS.iter().any(|m| m.starts_with(before.trim())) => METHODS.iter().map(|m| item(m, "")).chain(HEADERS.iter().map(|h| item(h, ""))).collect(),
            None if !before.contains(' ') => HEADERS.iter().map(|h| item(h, "")).collect(),
            Some((h, _)) if h.eq_ignore_ascii_case("content-type") || h.eq_ignore_ascii_case("accept") => KINDS.iter().map(|k| item(k, "")).collect(),
            Some((h, _)) if h.eq_ignore_ascii_case("authorization") => vec![item("Bearer", ""), item("Basic", "then a name and a password")],
            _ => Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "@host = https://a.test\n@base = {{host}}/v1\n\n### Log in\n# @name login\nPOST {{base}}/login HTTP/1.1\nContent-Type: application/json\n\n{\"who\": \"{{name}}\"}\n\n### List\n# @no-redirect\n# @timeout 5\nGET {{base}}/items\n    ?page=2\n    &size=10\nAuthorization: Bearer {{login.response.body.$.token}}\n\n###\nhttps://b.test/plain\n";

    #[test]
    fn reads_the_shared_format() {
        let (variables, requests) = read(FILE);
        assert_eq!(variables.len(), 2);
        assert_eq!(requests.iter().map(|r| (r.name.as_str(), r.method.as_str(), r.line)).collect::<Vec<_>>(), [("login", "POST", 6), ("List", "GET", 14), ("GET https://b.test/plain", "GET", 20)]);
        assert_eq!(requests[1].address, "{{base}}/items?page=2&size=10");
        assert!(!requests[1].follow && requests[1].seconds == 5 && requests[0].follow);
        assert_eq!(requests[0].body, "{\"who\": \"{{name}}\"}");
    }

    #[test]
    fn fills_in_variables_and_answers() {
        let (variables, requests) = read(FILE);
        let environment = BTreeMap::from([("name".to_string(), "Mo".to_string())]);
        let answer = Answer { status: 200, body: br#"{"token":"abc"}"#.to_vec(), ..Default::default() };
        let mut past = Past::new();
        let scope = |past: &Past| -> Vec<Result<Request, String>> {
            let s = Scope { file: variables.iter().cloned().collect(), environment: &environment, folder: "/tmp".into(), root: "/tmp".into(), past };
            requests.iter().map(|r| s.request(r)).collect()
        };
        let first = scope(&past);
        assert_eq!(first[0].as_ref().unwrap().body, "{\"who\": \"Mo\"}");
        assert!(first[1].as_ref().unwrap_err().contains("send login first"));
        past.insert("login".into(), (requests[0].clone(), answer));
        assert_eq!(scope(&past)[1].as_ref().unwrap().headers[0].1, "Bearer abc");
    }

    #[test]
    fn special_bodies() {
        let past = Past::new();
        let environment = BTreeMap::new();
        let scope = Scope { file: BTreeMap::new(), environment: &environment, folder: "/tmp".into(), root: "/tmp".into(), past: &past };
        let one = |t: &str| scope.request(&read(t).1[0]).unwrap();
        let g = one("GRAPHQL localhost:80/g\n\nquery Q($a: Int) {\n  x\n}\n\n{ \"a\": 1 }\n");
        assert_eq!((g.method.as_str(), g.address.as_str(), g.body.as_str()), ("POST", "http://localhost:80/g", "{\"query\":\"query Q($a: Int) {\\n  x\\n}\",\"variables\":{\"a\":1}}"));
        assert_eq!(one("POST x.test/a\nContent-Type: application/x-www-form-urlencoded\n\na=1\n&b=2\n").body, "a=1&b=2");
        assert_eq!(one("GET x.test\nAuthorization: Basic me secret\n").headers[0].1, "Basic bWU6c2VjcmV0");
        assert_eq!(one("GET /p q\nHost: x.test\n").address, "https://x.test/p%20q");
    }

    #[test]
    fn curl_there_and_back() {
        let text = from_curl("curl 'https://a.test/x?a=1' \\\n  -H 'Accept: */*' -H \"X-A: b c\" --data-raw $'{\"a\":\"it\\'s\"}' --compressed").unwrap();
        assert_eq!(text, "POST https://a.test/x?a=1\nAccept: */*\nX-A: b c\nContent-Type: application/x-www-form-urlencoded\n\n{\n  \"a\": \"it's\"\n}\n");
        let r = &read(&text).1[0];
        assert_eq!(shell_words(&as_curl(r)).last().unwrap(), &r.body);
        assert_eq!(from_curl("curl -XPUT -uu:p a.test -dx=1 -G").unwrap(), "PUT a.test?x=1\nAuthorization: Basic u p\n");
        assert!(from_curl("ls -la").is_err());
    }
}
