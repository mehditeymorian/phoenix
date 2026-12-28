//! Language servers, started only when something needs them and stopped when nothing does.
//!
//! Opening a project or reading a file never starts a server: names, structure and text search come from
//! the index. The first edit, completion, quick documentation or usage search does.
use crate::pack::{Manifest, Registry};
use crate::rpc::{Framing, Incoming, Peer};
use anyhow::{Context, Result, anyhow};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Position {
    pub line: u32,
    /// Bytes from the start of the line.
    pub column: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Location {
    pub path: PathBuf,
    pub start: Position,
    pub end: Position,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Error,
    Warning,
    Info,
    Hint,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Diagnostic {
    pub start: Position,
    pub end: Position,
    pub severity: Severity,
    pub message: String,
    pub source: String,
    pub unused: bool,
    /// As received, to send back when asking for fixes.
    pub raw: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextEdit {
    pub start: Position,
    pub end: Position,
    pub text: String,
}

#[derive(Debug, Clone, Default)]
pub struct WorkspaceEdit {
    pub files: Vec<(PathBuf, Vec<TextEdit>)>,
}

#[derive(Debug, Clone)]
pub struct Completion {
    pub label: String,
    pub detail: String,
    pub kind: u8,
    pub filter: String,
    pub sort: String,
    pub insert: String,
    pub is_snippet: bool,
    pub replace: Option<(Position, Position)>,
    pub extra: Vec<TextEdit>,
    pub raw: Value,
}

#[derive(Debug, Clone)]
pub struct Action {
    pub title: String,
    pub kind: String,
    pub preferred: bool,
    pub raw: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Starting,
    Ready,
    Working(String),
    Missing { command: String, install: Option<String> },
    Failed(String),
    Asleep,
}

pub enum Event {
    Diagnostics { path: PathBuf, items: Vec<Diagnostic> },
    Status { server: String, status: Status },
    /// An edit the server asked for while running a command.
    Apply(WorkspaceEdit),
}

/// A document as the editor has it now.
#[derive(Clone)]
pub struct Document {
    pub path: PathBuf,
    pub version: i32,
    pub text: Arc<str>,
}

type Reply<T> = Box<dyn FnOnce(Result<T>) + Send>;

pub struct Server {
    pub id: String,
    pub name: String,
    pub pid: u32,
    peer: Arc<Peer>,
    child: Mutex<std::process::Child>,
    state: Mutex<ServerState>,
    stopping: AtomicBool,
}

struct ServerState {
    ready: bool,
    utf8: bool,
    capabilities: Value,
    open: HashMap<PathBuf, i32>,
    /// Requests made before `initialize` finished.
    queued: Vec<Box<dyn FnOnce(&Arc<Server>) + Send>>,
    last_used: Instant,
    status: Status,
    progress: HashMap<String, String>,
}

pub struct Servers {
    root: PathBuf,
    packs: Arc<Registry>,
    running: Mutex<HashMap<String, Arc<Server>>>,
    /// Failed or missing servers, so a keystroke does not retry them forever.
    parked: Mutex<HashMap<String, Status>>,
    emit: Arc<dyn Fn(Event) + Send + Sync>,
    pub idle_after: Mutex<Duration>,
}

/// Servers ask for a section such as `python.analysis`. Packs either nest their settings the same way or, for
/// servers with one section only, leave its name out.
fn settings_for(settings: &Value, section: &str) -> Value {
    let first = section.split('.').next().unwrap_or("");
    if first.is_empty() || settings.get(first).is_none() {
        return settings.clone();
    }
    section.split('.').fold(settings, |value, key| &value[key]).clone()
}

impl Servers {
    pub fn new(root: &Path, packs: Arc<Registry>, emit: impl Fn(Event) + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            root: root.to_path_buf(),
            packs,
            running: Mutex::new(HashMap::new()),
            parked: Mutex::new(HashMap::new()),
            emit: Arc::new(emit),
            idle_after: Mutex::new(Duration::from_secs(600)),
        })
    }

    /// (name, status, memory) for every server that runs or failed to.
    pub fn overview(&self) -> Vec<(String, Status, u64)> {
        let mut list: Vec<_> = self
            .running
            .lock()
            .values()
            .map(|s| (s.name.clone(), s.state.lock().status.clone(), crate::usage::memory(s.pid).unwrap_or(0)))
            .collect();
        list.extend(self.parked.lock().iter().map(|(name, status)| (name.clone(), status.clone(), 0)));
        list.sort_by(|a, b| a.0.cmp(&b.0));
        list
    }

    pub fn is_running(&self, path: &Path) -> bool {
        self.manifest(path).is_some_and(|(_, tool)| self.running.lock().contains_key(&tool))
    }

    pub fn has_server(&self, path: &Path) -> bool {
        self.manifest(path).is_some()
    }

    fn manifest(&self, path: &Path) -> Option<(Arc<Manifest>, String)> {
        let manifest = self.packs.for_path(path)?;
        let owner = match &manifest.server_of {
            Some(other) if manifest.server.is_none() => self.packs.manifest(other)?,
            _ => manifest.clone(),
        };
        let command = owner.server.as_ref()?.command.clone();
        Some((owner, command))
    }

    /// Forgets failures, for example after the user installed the server.
    pub fn retry(&self) {
        self.parked.lock().clear();
    }

    pub fn stop(&self, name: &str) {
        let server = {
            let mut running = self.running.lock();
            let key = running.iter().find(|(_, s)| s.name == name).map(|(k, _)| k.clone());
            key.and_then(|key| running.remove(&key))
        };
        if let Some(server) = server {
            server.shutdown();
            (self.emit)(Event::Status { server: server.name.clone(), status: Status::Asleep });
        }
    }

    pub fn stop_all(&self) {
        let servers: Vec<_> = self.running.lock().drain().map(|(_, s)| s).collect();
        for server in servers {
            server.shutdown();
        }
    }

    /// Stops servers nobody has used for a while. They come back on the next request.
    pub fn sleep_idle(&self) {
        let limit = *self.idle_after.lock();
        let idle: Vec<String> = self
            .running
            .lock()
            .values()
            .filter(|s| s.state.lock().last_used.elapsed() > limit)
            .map(|s| s.name.clone())
            .collect();
        for name in idle {
            log::info!("{name} idle, stopping");
            self.stop(&name);
        }
    }

    pub fn server(self: &Arc<Self>, path: &Path) -> Result<Arc<Server>> {
        let (manifest, key) = self.manifest(path).context("no language server for this file")?;
        let mut running = self.running.lock();
        if let Some(server) = running.get(&key).filter(|s| !s.peer.is_closed()) {
            return Ok(server.clone());
        }
        running.remove(&key);
        if let Some(status) = self.parked.lock().get(&key) {
            return Err(anyhow!("{key}: {status:?}"));
        }
        let tool = manifest.server.as_ref().context("no language server")?;
        if crate::paths::which(&tool.command).is_none() {
            let status = Status::Missing { command: tool.command.clone(), install: tool.install.clone() };
            self.parked.lock().insert(key.clone(), status.clone());
            (self.emit)(Event::Status { server: key.clone(), status });
            return Err(anyhow!("{key} is not installed"));
        }
        let mut child = crate::rpc::spawn(&tool.command, &tool.args, &self.root, &key.replace('/', "_"))?;
        let (stdin, stdout) = (child.stdin.take().context("stdin")?, child.stdout.take().context("stdout")?);
        let settings = tool.settings.as_ref().and_then(|s| serde_json::to_value(s).ok()).map(|s| crate::run::settings(s, &self.root)).unwrap_or(json!({}));
        let pid = child.id();
        let link: Arc<Mutex<std::sync::Weak<Server>>> = Arc::default();
        let (handler_link, emit, name, owner) = (link.clone(), self.emit.clone(), key.clone(), Arc::downgrade(self));
        let handler_settings = settings.clone();
        let peer = Peer::start(&key, stdout, stdin, Framing::Headers, move |peer, incoming| {
            let server = handler_link.lock().upgrade();
            match incoming {
                Incoming::Request { id, method, params } => {
                    let result = match method.as_str() {
                        "workspace/configuration" => {
                            let items = params["items"].as_array().cloned().unwrap_or_else(|| vec![Value::Null]);
                            json!(items.iter().map(|i| settings_for(&handler_settings, i["section"].as_str().unwrap_or(""))).collect::<Vec<_>>())
                        }
                        "workspace/applyEdit" => {
                            if let Some(server) = &server {
                                emit(Event::Apply(server.workspace_edit(&params["edit"])));
                            }
                            json!({"applied": true})
                        }
                        "workspace/workspaceFolders" => Value::Null,
                        _ => Value::Null,
                    };
                    peer.respond(id, Ok(result));
                }
                Incoming::Notification { method, params } => {
                    let Some(server) = server else { return };
                    match method.as_str() {
                        "textDocument/publishDiagnostics" => {
                            if let Some(path) = params["uri"].as_str().and_then(uri_to_path) {
                                let lines = Lines::read(&path);
                                let items = params["diagnostics"]
                                    .as_array()
                                    .map(|list| list.iter().filter_map(|d| server.diagnostic(d, &lines)).collect())
                                    .unwrap_or_default();
                                emit(Event::Diagnostics { path, items });
                            }
                        }
                        "$/progress" => {
                            let token = params["token"].to_string();
                            let value = &params["value"];
                            let status = {
                                let mut state = server.state.lock();
                                match value["kind"].as_str() {
                                    Some("begin") => {
                                        state.progress.insert(token, value["title"].as_str().unwrap_or("Working").to_string());
                                    }
                                    Some("end") => {
                                        state.progress.remove(&token);
                                    }
                                    _ => {}
                                }
                                state.status = state.progress.values().next().map_or(Status::Ready, |t| Status::Working(t.clone()));
                                state.status.clone()
                            };
                            emit(Event::Status { server: server.name.clone(), status });
                        }
                        _ => {}
                    }
                }
                Incoming::Closed => {
                    let expected = server.as_ref().is_some_and(|s| s.stopping.load(Ordering::Acquire));
                    if !expected {
                        let status = Status::Failed("stopped unexpectedly".into());
                        if let Some(owner) = owner.upgrade() {
                            owner.running.lock().remove(&name);
                            owner.parked.lock().insert(name.clone(), status.clone());
                        }
                        emit(Event::Status { server: name.clone(), status });
                    }
                }
            }
        });
        let server = Arc::new(Server {
            id: manifest.id.clone(),
            name: key.clone(),
            pid,
            peer,
            child: Mutex::new(child),
            state: Mutex::new(ServerState {
                ready: false,
                utf8: false,
                capabilities: Value::Null,
                open: HashMap::new(),
                queued: Vec::new(),
                last_used: Instant::now(),
                status: Status::Starting,
                progress: HashMap::new(),
            }),
            stopping: AtomicBool::new(false),
        });
        *link.lock() = Arc::downgrade(&server);
        running.insert(key.clone(), server.clone());
        drop(running);
        (self.emit)(Event::Status { server: key, status: Status::Starting });
        server.initialize(&self.root, settings, self.emit.clone());
        Ok(server)
    }

    pub fn language_id(&self, path: &Path) -> String {
        self.packs.for_path(path).map_or_else(String::new, |m| m.language_id.clone().unwrap_or_else(|| m.id.clone()))
    }
}

impl Server {
    fn initialize(self: &Arc<Self>, root: &Path, settings: Value, emit: Arc<dyn Fn(Event) + Send + Sync>) {
        let uri = path_to_uri(root);
        let params = json!({
            "processId": std::process::id(),
            "clientInfo": {"name": "Phoenix", "version": env!("CARGO_PKG_VERSION")},
            "rootUri": uri,
            "workspaceFolders": [{"uri": uri, "name": root.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()}],
            "initializationOptions": settings,
            "capabilities": {
                "general": {"positionEncodings": ["utf-8", "utf-16"]},
                "window": {"workDoneProgress": true},
                "workspace": {
                    "applyEdit": true, "configuration": true, "workspaceFolders": true,
                    "workspaceEdit": {"documentChanges": true},
                    "didChangeWatchedFiles": {"dynamicRegistration": false}
                },
                "textDocument": {
                    "synchronization": {"didSave": true},
                    "publishDiagnostics": {"tagSupport": {"valueSet": [1, 2]}, "relatedInformation": false},
                    "completion": {"completionItem": {
                        "snippetSupport": true, "insertReplaceSupport": false, "documentationFormat": ["markdown"],
                        "resolveSupport": {"properties": ["additionalTextEdits", "documentation"]}
                    }, "contextSupport": true},
                    "hover": {"contentFormat": ["markdown", "plaintext"]},
                    "signatureHelp": {"signatureInformation": {"documentationFormat": ["plaintext"], "parameterInformation": {"labelOffsetSupport": false}}},
                    "definition": {"linkSupport": false}, "implementation": {"linkSupport": false}, "typeDefinition": {"linkSupport": false},
                    "references": {}, "documentHighlight": {}, "formatting": {}, "inlayHint": {},
                    "rename": {"prepareSupport": false},
                    "codeAction": {
                        "codeActionLiteralSupport": {"codeActionKind": {"valueSet": ["", "quickfix", "refactor", "refactor.extract", "refactor.inline", "refactor.rewrite", "source", "source.organizeImports"]}},
                        "isPreferredSupport": true, "resolveSupport": {"properties": ["edit"]}, "dataSupport": true
                    }
                }
            }
        });
        let this = self.clone();
        self.peer.request("initialize", params, move |result| match result {
            Ok(result) => {
                this.peer.notify("initialized", json!({}));
                let queued = {
                    let mut state = this.state.lock();
                    state.utf8 = result["capabilities"]["positionEncoding"] == "utf-8";
                    state.capabilities = result["capabilities"].clone();
                    state.ready = true;
                    state.status = Status::Ready;
                    std::mem::take(&mut state.queued)
                };
                emit(Event::Status { server: this.name.clone(), status: Status::Ready });
                for work in queued {
                    work(&this);
                }
            }
            Err(error) => {
                let status = Status::Failed(format!("{error:#}"));
                this.state.lock().status = status.clone();
                emit(Event::Status { server: this.name.clone(), status });
            }
        });
    }

    fn when_ready(self: &Arc<Self>, work: impl FnOnce(&Arc<Server>) + Send + 'static) {
        {
            let mut state = self.state.lock();
            state.last_used = Instant::now();
            if !state.ready {
                state.queued.push(Box::new(work));
                return;
            }
        }
        work(self);
    }

    pub fn supports(&self, capability: &str) -> bool {
        let state = self.state.lock();
        !state.ready || !matches!(state.capabilities.get(capability), None | Some(Value::Null) | Some(Value::Bool(false)))
    }

    fn shutdown(self: &Arc<Self>) {
        self.stopping.store(true, Ordering::Release);
        let this = self.clone();
        std::thread::spawn(move || {
            let _ = this.peer.call("shutdown", Value::Null, Duration::from_secs(2));
            this.peer.notify("exit", Value::Null);
            let mut child = this.child.lock();
            for _ in 0..20 {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = child.kill();
            let _ = child.wait();
        });
    }

    /// Makes sure the server has this version of the document.
    pub fn sync(self: &Arc<Self>, language: String, document: Document) {
        self.when_ready(move |server| server.sync_now(&language, &document));
    }

    fn sync_now(&self, language: &str, document: &Document) {
        let known = self.state.lock().open.insert(document.path.clone(), document.version);
        let uri = path_to_uri(&document.path);
        match known {
            None => self.peer.notify(
                "textDocument/didOpen",
                json!({"textDocument": {"uri": uri, "languageId": language, "version": document.version, "text": &*document.text}}),
            ),
            Some(version) if version != document.version => self.peer.notify(
                "textDocument/didChange",
                json!({"textDocument": {"uri": uri, "version": document.version}, "contentChanges": [{"text": &*document.text}]}),
            ),
            _ => {}
        }
    }

    pub fn close(self: &Arc<Self>, path: PathBuf) {
        self.when_ready(move |server| {
            if server.state.lock().open.remove(&path).is_some() {
                server.peer.notify("textDocument/didClose", json!({"textDocument": {"uri": path_to_uri(&path)}}));
            }
        });
    }

    pub fn saved(self: &Arc<Self>, path: PathBuf) {
        self.when_ready(move |server| {
            server.peer.notify("textDocument/didSave", json!({"textDocument": {"uri": path_to_uri(&path)}}));
        });
    }

    pub fn files_changed(self: &Arc<Self>, paths: Vec<PathBuf>) {
        self.when_ready(move |server| {
            let changes: Vec<Value> = paths
                .iter()
                .map(|p| json!({"uri": path_to_uri(p), "type": if p.exists() { 2 } else { 3 }}))
                .collect();
            server.peer.notify("workspace/didChangeWatchedFiles", json!({"changes": changes}));
        });
    }

    /// Sends a request about a place in a document, after syncing it.
    fn ask<T: Send + 'static>(
        self: &Arc<Self>,
        method: &'static str,
        language: String,
        document: Document,
        params: impl FnOnce(&Server, &Lines) -> Value + Send + 'static,
        read: impl FnOnce(&Server, &Lines, Value) -> T + Send + 'static,
        reply: Reply<T>,
    ) {
        self.when_ready(move |server| {
            server.sync_now(&language, &document);
            let lines = Lines::new(document.text.clone());
            let mut params = params(server, &lines);
            params["textDocument"] = json!({"uri": path_to_uri(&document.path)});
            let this = server.clone();
            server.peer.request(method, params, move |result| reply(result.map(|value| read(&this, &lines, value))));
        });
    }

    pub fn locate(
        self: &Arc<Self>,
        method: &'static str,
        language: String,
        document: Document,
        at: Position,
        reply: impl FnOnce(Result<Vec<Location>>) + Send + 'static,
    ) {
        let origin = document.clone();
        self.ask(
            method,
            language,
            document,
            move |s, l| json!({"position": s.position_out(at, l), "context": {"includeDeclaration": false}}),
            move |s, l, v| s.locations(&v, &origin.path, l),
            Box::new(reply),
        );
    }

    pub fn hover(self: &Arc<Self>, language: String, document: Document, at: Position, reply: impl FnOnce(Result<String>) + Send + 'static) {
        self.ask(
            "textDocument/hover",
            language,
            document,
            move |s, l| json!({"position": s.position_out(at, l)}),
            |_, _, v| markup(&v["contents"]),
            Box::new(reply),
        );
    }

    pub fn signature(self: &Arc<Self>, language: String, document: Document, at: Position, reply: impl FnOnce(Result<Option<(String, String)>>) + Send + 'static) {
        self.ask(
            "textDocument/signatureHelp",
            language,
            document,
            move |s, l| json!({"position": s.position_out(at, l)}),
            |_, _, v| {
                let signature = &v["signatures"][v["activeSignature"].as_u64().unwrap_or(0) as usize];
                let label = signature["label"].as_str()?.to_string();
                let active = signature["activeParameter"].as_u64().or(v["activeParameter"].as_u64()).unwrap_or(0) as usize;
                let parameter = signature["parameters"][active]["label"].as_str().unwrap_or_default().to_string();
                Some((label, parameter))
            },
            Box::new(reply),
        );
    }

    pub fn complete(self: &Arc<Self>, language: String, document: Document, at: Position, reply: impl FnOnce(Result<Vec<Completion>>) + Send + 'static) {
        self.ask(
            "textDocument/completion",
            language,
            document,
            move |s, l| json!({"position": s.position_out(at, l), "context": {"triggerKind": 1}}),
            |s, l, v| {
                let items = v.as_array().or_else(|| v["items"].as_array()).cloned().unwrap_or_default();
                items.into_iter().map(|item| s.completion(item, l)).collect()
            },
            Box::new(reply),
        );
    }

    fn completion(&self, item: Value, lines: &Lines) -> Completion {
        let label = item["label"].as_str().unwrap_or_default().to_string();
        let edit = &item["textEdit"];
        let range = edit.get("range").or_else(|| edit.get("replace"));
        Completion {
            detail: item["labelDetails"]["detail"].as_str().or(item["detail"].as_str()).unwrap_or_default().to_string(),
            kind: item["kind"].as_u64().unwrap_or(0) as u8,
            filter: item["filterText"].as_str().unwrap_or(&label).to_string(),
            sort: item["sortText"].as_str().unwrap_or(&label).to_string(),
            insert: edit["newText"].as_str().or(item["insertText"].as_str()).unwrap_or(&label).to_string(),
            is_snippet: item["insertTextFormat"] == 2,
            replace: range.map(|r| self.range_in(r, lines)),
            extra: self.text_edits(&item["additionalTextEdits"], lines),
            label,
            raw: item,
        }
    }

    pub fn actions(
        self: &Arc<Self>,
        language: String,
        document: Document,
        range: (Position, Position),
        diagnostics: Vec<Value>,
        only: Option<&'static str>,
        reply: impl FnOnce(Result<Vec<Action>>) + Send + 'static,
    ) {
        self.ask(
            "textDocument/codeAction",
            language,
            document,
            move |s, l| {
                let mut context = json!({"diagnostics": diagnostics, "triggerKind": 1});
                if let Some(only) = only {
                    context["only"] = json!([only]);
                }
                json!({"range": {"start": s.position_out(range.0, l), "end": s.position_out(range.1, l)}, "context": context})
            },
            |_, _, v| {
                let list = v.as_array().cloned().unwrap_or_default();
                list.into_iter()
                    .filter(|a| a["disabled"].is_null())
                    .map(|raw| Action {
                        title: raw["title"].as_str().unwrap_or_default().to_string(),
                        kind: raw["kind"].as_str().unwrap_or_default().to_string(),
                        preferred: raw["isPreferred"] == true,
                        raw,
                    })
                    .collect()
            },
            Box::new(reply),
        );
    }

    /// Runs an action. The result is an edit for the caller to apply; commands may also send `Event::Apply`.
    pub fn run_action(self: &Arc<Self>, action: Action, reply: impl FnOnce(Result<WorkspaceEdit>) + Send + 'static) {
        self.when_ready(move |server| {
            let this = server.clone();
            let finish = move |raw: Value| {
                let edit = this.workspace_edit(&raw["edit"]);
                let command = if raw["command"].is_object() { raw["command"].clone() } else { raw.clone() };
                if let Some(name) = command["command"].as_str() {
                    let arguments = command["arguments"].clone();
                    this.peer.request("workspace/executeCommand", json!({"command": name, "arguments": arguments}), |result| {
                        if let Err(error) = result {
                            log::warn!("command: {error:#}");
                        }
                    });
                }
                reply(Ok(edit));
            };
            let needs_resolve = action.raw["edit"].is_null() && action.raw["command"].is_null();
            if needs_resolve {
                server.peer.request("codeAction/resolve", action.raw.clone(), move |result| finish(result.unwrap_or(action.raw)));
            } else {
                finish(action.raw);
            }
        });
    }

    pub fn rename(self: &Arc<Self>, language: String, document: Document, at: Position, name: String, reply: impl FnOnce(Result<WorkspaceEdit>) + Send + 'static) {
        self.ask(
            "textDocument/rename",
            language,
            document,
            move |s, l| json!({"position": s.position_out(at, l), "newName": name}),
            |s, _, v| s.workspace_edit(&v),
            Box::new(reply),
        );
    }

    pub fn format(self: &Arc<Self>, language: String, document: Document, tab: usize, hard_tabs: bool, reply: impl FnOnce(Result<Vec<TextEdit>>) + Send + 'static) {
        self.ask(
            "textDocument/formatting",
            language,
            document,
            move |_, _| json!({"options": {"tabSize": tab, "insertSpaces": !hard_tabs, "trimTrailingWhitespace": true, "insertFinalNewline": true}}),
            |s, l, v| s.text_edits(&v, l),
            Box::new(reply),
        );
    }

    pub fn inlay_hints(self: &Arc<Self>, language: String, document: Document, lines: (u32, u32), reply: impl FnOnce(Result<Vec<(Position, String)>>) + Send + 'static) {
        self.ask(
            "textDocument/inlayHint",
            language,
            document,
            move |_, _| json!({"range": {"start": {"line": lines.0, "character": 0}, "end": {"line": lines.1, "character": 0}}}),
            |s, l, v| {
                let list = v.as_array().cloned().unwrap_or_default();
                list.iter()
                    .map(|hint| {
                        let label = match &hint["label"] {
                            Value::String(text) => text.clone(),
                            Value::Array(parts) => parts.iter().filter_map(|p| p["value"].as_str()).collect(),
                            _ => String::new(),
                        };
                        (s.position_in(&hint["position"], l), label)
                    })
                    .collect()
            },
            Box::new(reply),
        );
    }

    // ---------------------------------------------------------------- conversions

    fn position_out(&self, position: Position, lines: &Lines) -> Value {
        let character = if self.state.lock().utf8 {
            position.column
        } else {
            let line = lines.get(position.line);
            let end = floor_boundary(line, position.column as usize);
            line[..end].encode_utf16().count() as u32
        };
        json!({"line": position.line, "character": character})
    }

    fn position_in(&self, value: &Value, lines: &Lines) -> Position {
        let line = value["line"].as_u64().unwrap_or(0) as u32;
        let character = value["character"].as_u64().unwrap_or(0) as usize;
        if self.state.lock().utf8 {
            return Position { line, column: character as u32 };
        }
        let text = lines.get(line);
        let mut units = 0;
        let column = text
            .char_indices()
            .find_map(|(i, c)| {
                let here = units;
                units += c.len_utf16();
                (here >= character).then_some(i)
            })
            .unwrap_or(text.len());
        Position { line, column: column as u32 }
    }

    fn range_in(&self, range: &Value, lines: &Lines) -> (Position, Position) {
        (self.position_in(&range["start"], lines), self.position_in(&range["end"], lines))
    }

    fn locations(&self, value: &Value, origin: &Path, origin_lines: &Lines) -> Vec<Location> {
        let list = match value {
            Value::Array(list) => list.clone(),
            Value::Object(_) => vec![value.clone()],
            _ => Vec::new(),
        };
        let mut cache: HashMap<PathBuf, Lines> = HashMap::new();
        list.iter()
            .filter_map(|item| {
                let path = item["uri"].as_str().or(item["targetUri"].as_str()).and_then(uri_to_path)?;
                let range = item.get("range").or_else(|| item.get("targetSelectionRange"))?;
                let (start, end) = if path == origin {
                    self.range_in(range, origin_lines)
                } else {
                    let lines = cache.entry(path.clone()).or_insert_with(|| Lines::read(&path));
                    self.range_in(range, lines)
                };
                Some(Location { path, start, end })
            })
            .collect()
    }

    fn diagnostic(&self, value: &Value, lines: &Lines) -> Option<Diagnostic> {
        let (start, end) = self.range_in(&value["range"], lines);
        Some(Diagnostic {
            start,
            end,
            severity: match value["severity"].as_u64() {
                Some(2) => Severity::Warning,
                Some(3) => Severity::Info,
                Some(4) => Severity::Hint,
                _ => Severity::Error,
            },
            message: value["message"].as_str()?.to_string(),
            source: value["source"].as_str().unwrap_or_default().to_string(),
            unused: value["tags"].as_array().is_some_and(|t| t.contains(&json!(1))),
            raw: value.clone(),
        })
    }

    fn text_edits(&self, value: &Value, lines: &Lines) -> Vec<TextEdit> {
        let list = value.as_array().cloned().unwrap_or_default();
        list.iter()
            .filter_map(|edit| {
                let (start, end) = self.range_in(edit.get("range")?, lines);
                Some(TextEdit { start, end, text: edit["newText"].as_str()?.to_string() })
            })
            .collect()
    }

    fn workspace_edit(&self, value: &Value) -> WorkspaceEdit {
        let mut edit = WorkspaceEdit::default();
        let mut add = |uri: &str, edits: &Value| {
            if let Some(path) = uri_to_path(uri) {
                let lines = Lines::read(&path);
                edit.files.push((path, self.text_edits(edits, &lines)));
            }
        };
        if let Some(changes) = value["changes"].as_object() {
            changes.iter().for_each(|(uri, edits)| add(uri, edits));
        }
        for change in value["documentChanges"].as_array().into_iter().flatten() {
            if let Some(uri) = change["textDocument"]["uri"].as_str() {
                add(uri, &change["edits"]);
            }
        }
        edit
    }
}

/// Text split into lines, to translate between byte and UTF-16 columns.
struct Lines {
    text: Arc<str>,
    starts: Vec<usize>,
}

impl Lines {
    fn new(text: Arc<str>) -> Self {
        let starts = std::iter::once(0).chain(memchr::memchr_iter(b'\n', text.as_bytes()).map(|i| i + 1)).collect();
        Self { text, starts }
    }

    fn read(path: &Path) -> Self {
        Self::new(std::fs::read_to_string(path).unwrap_or_default().into())
    }

    fn get(&self, line: u32) -> &str {
        let line = line as usize;
        let Some(&start) = self.starts.get(line) else { return "" };
        let end = self.starts.get(line + 1).map_or(self.text.len(), |e| e - 1);
        &self.text[start..end]
    }
}

pub fn floor_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn markup(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts.iter().map(markup).collect::<Vec<_>>().join("\n\n"),
        Value::Object(map) => match (map.get("language").and_then(Value::as_str), map.get("value").and_then(Value::as_str)) {
            (Some(language), Some(text)) => format!("```{language}\n{text}\n```"),
            (None, Some(text)) => text.to_string(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

pub fn path_to_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for byte in path.to_string_lossy().bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => uri.push(byte as char),
            _ => uri.push_str(&format!("%{byte:02X}")),
        }
    }
    uri
}

pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?.as_bytes();
    let mut bytes = Vec::with_capacity(rest.len());
    let mut i = 0;
    while i < rest.len() {
        let hex = (rest[i] == b'%').then(|| rest.get(i + 1..i + 3)).flatten();
        match hex.and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(byte) => {
                bytes.push(byte);
                i += 3;
            }
            None => {
                bytes.push(rest[i]);
                i += 1;
            }
        }
    }
    String::from_utf8(bytes).ok().map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_get_the_section_they_ask_for() {
        let nested = json!({"python": {"pythonPath": "/x", "analysis": {"mode": "open"}}});
        assert_eq!(settings_for(&nested, "python.analysis"), json!({"mode": "open"}));
        assert_eq!(settings_for(&nested, "python")["pythonPath"], "/x");
        assert_eq!(settings_for(&json!({"staticcheck": false}), "gopls"), json!({"staticcheck": false}));
    }
}
