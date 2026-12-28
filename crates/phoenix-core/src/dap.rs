//! A client for the Debug Adapter Protocol: Delve, debugpy, lldb-dap and friends.
use crate::pack::Debugger;
use crate::rpc::{Framing, read_message, write_message};
use anyhow::{Context, Result, anyhow, bail};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;

/// Lines (zero-based) with breakpoints, per file.
pub type Breakpoints = BTreeMap<PathBuf, BTreeMap<u32, Option<String>>>;

#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub id: i64,
    pub name: String,
    pub path: Option<PathBuf>,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Variable {
    pub name: String,
    pub value: String,
    pub kind: String,
    /// Non-zero when it has children.
    pub reference: i64,
}

pub enum Event {
    Running,
    Stopped { reason: String, thread: i64, frames: Vec<Frame> },
    Output { text: String, error: bool },
    /// Which breakpoints the adapter accepted.
    Verified { path: PathBuf, lines: BTreeSet<u32> },
    Finished { message: Option<String> },
}

type Reply = Box<dyn FnOnce(Result<Value>) + Send>;

pub struct Session {
    writer: Mutex<Box<dyn Write + Send>>,
    pending: Mutex<HashMap<i64, Reply>>,
    next: AtomicI64,
    child: Mutex<std::process::Child>,
    pub pid: u32,
    done: AtomicBool,
    emit: Box<dyn Fn(Event) + Send + Sync>,
    breakpoints: Mutex<Breakpoints>,
}

impl Session {
    /// Starts the adapter and launches the program. Events arrive through `emit` from other threads.
    pub fn start(
        debugger: &Debugger,
        arguments: Value,
        cwd: &Path,
        breakpoints: Breakpoints,
        emit: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Arc<Self>> {
        let tcp = debugger.transport == "tcp";
        let port = if tcp { std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port() } else { 0 };
        let args: Vec<String> = debugger.tool.args.iter().map(|a| a.replace("{port}", &port.to_string())).collect();
        let mut child = crate::rpc::spawn(&debugger.tool.command, &args, cwd, "debugger")?;
        let (reader, writer): (Box<dyn Read + Send>, Box<dyn Write + Send>) = if tcp {
            let mut stream = None;
            for _ in 0..100 {
                if let Ok(connected) = std::net::TcpStream::connect(("127.0.0.1", port)) {
                    stream = Some(connected);
                    break;
                }
                if let Some(status) = child.try_wait()? {
                    bail!("{} exited ({status})", debugger.tool.command);
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            // Nothing reads the adapter's own output, and a full pipe would stall it.
            if let Some(mut stdout) = child.stdout.take() {
                std::thread::spawn(move || std::io::copy(&mut stdout, &mut std::io::sink()));
            }
            let stream = stream.with_context(|| format!("{} did not open its port", debugger.tool.command))?;
            (Box::new(stream.try_clone()?), Box::new(stream))
        } else {
            (Box::new(child.stdout.take().context("stdout")?), Box::new(child.stdin.take().context("stdin")?))
        };
        let session = Arc::new(Self {
            writer: Mutex::new(writer),
            pending: Mutex::new(HashMap::new()),
            next: AtomicI64::new(1),
            pid: child.id(),
            child: Mutex::new(child),
            done: AtomicBool::new(false),
            emit: Box::new(emit),
            breakpoints: Mutex::new(breakpoints),
        });
        let reading = session.clone();
        std::thread::Builder::new().name("debugger".into()).spawn(move || reading.read(reader))?;
        let this = session.clone();
        session.request(
            "initialize",
            json!({
                "clientID": "phoenix", "clientName": "Phoenix", "adapterID": "phoenix", "pathFormat": "path",
                "linesStartAt1": true, "columnsStartAt1": true, "supportsVariableType": true, "supportsRunInTerminalRequest": false
            }),
            move |result| {
                if let Err(error) = result {
                    return this.finish(Some(format!("{error:#}")));
                }
                let failed = this.clone();
                this.request("launch", arguments, move |result| {
                    if let Err(error) = result {
                        failed.finish(Some(format!("{error:#}")));
                    }
                });
            },
        );
        Ok(session)
    }

    fn read(self: Arc<Self>, reader: Box<dyn Read + Send>) {
        let mut reader = BufReader::new(reader);
        while let Ok(Some(mut message)) = read_message(&mut reader, Framing::Headers) {
            match message["type"].as_str() {
                Some("response") => {
                    let id = message["request_seq"].as_i64().unwrap_or(0);
                    let reply = self.pending.lock().remove(&id);
                    if let Some(reply) = reply {
                        reply(if message["success"] == true {
                            Ok(message["body"].take())
                        } else {
                            let text = message["body"]["error"]["format"].as_str().or(message["message"].as_str()).unwrap_or("failed");
                            Err(anyhow!("{text}"))
                        });
                    }
                }
                Some("event") => self.event(message["event"].as_str().unwrap_or_default().to_string(), &message["body"]),
                Some("request") => {
                    let reply = json!({"seq": self.next.fetch_add(1, Ordering::Relaxed), "type": "response", "request_seq": message["seq"], "command": message["command"], "success": false, "message": "unsupported"});
                    let _ = write_message(&mut *self.writer.lock(), Framing::Headers, &reply);
                }
                _ => {}
            }
        }
        self.finish(None);
    }

    fn event(self: &Arc<Self>, name: String, body: &Value) {
        match name.as_str() {
            "initialized" => {
                let files: Vec<PathBuf> = self.breakpoints.lock().keys().cloned().collect();
                for path in files {
                    self.send_breakpoints(&path);
                }
                self.request("setExceptionBreakpoints", json!({"filters": []}), |_| {});
                self.request("configurationDone", json!({}), |_| {});
                (self.emit)(Event::Running);
            }
            "stopped" => {
                let thread = body["threadId"].as_i64().unwrap_or(1);
                let reason = body["description"].as_str().or(body["reason"].as_str()).unwrap_or("paused").to_string();
                let reason = match body["text"].as_str() {
                    Some(text) if !text.is_empty() => format!("{reason}: {text}"),
                    _ => reason,
                };
                self.stack(thread, reason);
            }
            "continued" => (self.emit)(Event::Running),
            "output" => {
                let category = body["category"].as_str().unwrap_or("console");
                if category != "telemetry" {
                    let text = body["output"].as_str().unwrap_or_default().to_string();
                    (self.emit)(Event::Output { text, error: category == "stderr" });
                }
            }
            "terminated" => self.finish(None),
            _ => {}
        }
    }

    fn stack(self: &Arc<Self>, thread: i64, reason: String) {
        let this = self.clone();
        self.request("stackTrace", json!({"threadId": thread, "startFrame": 0, "levels": 60}), move |result| {
            let frames = result
                .map(|body| {
                    body["stackFrames"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|f| Frame {
                            id: f["id"].as_i64().unwrap_or(0),
                            name: f["name"].as_str().unwrap_or("?").to_string(),
                            path: f["source"]["path"].as_str().map(PathBuf::from),
                            line: f["line"].as_u64().unwrap_or(1).saturating_sub(1) as u32,
                        })
                        .collect()
                })
                .unwrap_or_default();
            (this.emit)(Event::Stopped { reason, thread, frames });
        });
    }

    fn finish(&self, message: Option<String>) {
        if self.done.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut child = self.child.lock();
        let _ = child.kill();
        let _ = child.wait();
        (self.emit)(Event::Finished { message });
    }

    pub fn is_done(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }

    fn request(&self, command: &str, arguments: Value, reply: impl FnOnce(Result<Value>) + Send + 'static) {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.pending.lock().insert(id, Box::new(reply));
        let message = json!({"seq": id, "type": "request", "command": command, "arguments": arguments});
        let sent = write_message(&mut *self.writer.lock(), Framing::Headers, &message);
        if let Err(error) = sent
            && let Some(reply) = self.pending.lock().remove(&id)
        {
            reply(Err(error));
        }
    }

    pub fn set_breakpoints(self: &Arc<Self>, breakpoints: Breakpoints) {
        let mut files: BTreeSet<PathBuf> = breakpoints.keys().cloned().collect();
        files.extend(std::mem::replace(&mut *self.breakpoints.lock(), breakpoints).into_keys());
        for path in files {
            self.send_breakpoints(&path);
        }
    }

    fn send_breakpoints(self: &Arc<Self>, path: &Path) {
        let lines = self.breakpoints.lock().get(path).cloned().unwrap_or_default();
        let list: Vec<Value> = lines
            .iter()
            .map(|(line, condition)| match condition {
                Some(condition) => json!({"line": line + 1, "condition": condition}),
                None => json!({"line": line + 1}),
            })
            .collect();
        let (this, path) = (self.clone(), path.to_path_buf());
        self.request("setBreakpoints", json!({"source": {"path": path}, "breakpoints": list}), move |result| {
            if let Ok(body) = result {
                let verified = body["breakpoints"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|b| b["verified"] == true)
                    .filter_map(|b| Some(b["line"].as_u64()? as u32 - 1))
                    .collect();
                (this.emit)(Event::Verified { path, lines: verified });
            }
        });
    }

    /// `continue`, `next`, `stepIn`, `stepOut` or `pause`.
    pub fn step(self: &Arc<Self>, command: &'static str, thread: i64) {
        let this = self.clone();
        self.request(command, json!({"threadId": thread}), move |result| {
            if result.is_ok() && command != "pause" {
                (this.emit)(Event::Running);
            }
        });
    }

    pub fn scopes(&self, frame: i64, reply: impl FnOnce(Vec<Variable>) + Send + 'static) {
        self.request("scopes", json!({"frameId": frame}), move |result| {
            let list = result.map(|body| body["scopes"].as_array().cloned().unwrap_or_default()).unwrap_or_default();
            reply(
                list.iter()
                    .filter(|s| s["expensive"] != true)
                    .map(|s| Variable {
                        name: s["name"].as_str().unwrap_or_default().to_string(),
                        value: String::new(),
                        kind: String::new(),
                        reference: s["variablesReference"].as_i64().unwrap_or(0),
                    })
                    .collect(),
            );
        });
    }

    pub fn variables(&self, reference: i64, reply: impl FnOnce(Vec<Variable>) + Send + 'static) {
        self.request("variables", json!({"variablesReference": reference, "count": 200}), move |result| {
            let list = result.map(|body| body["variables"].as_array().cloned().unwrap_or_default()).unwrap_or_default();
            reply(list.iter().map(read_variable).collect());
        });
    }

    pub fn evaluate(&self, expression: &str, frame: Option<i64>, reply: impl FnOnce(Result<Variable>) + Send + 'static) {
        let name = expression.to_string();
        self.request("evaluate", json!({"expression": expression, "frameId": frame, "context": "repl"}), move |result| {
            reply(result.map(|body| Variable {
                name,
                value: body["result"].as_str().unwrap_or_default().to_string(),
                kind: body["type"].as_str().unwrap_or_default().to_string(),
                reference: body["variablesReference"].as_i64().unwrap_or(0),
            }));
        });
    }

    pub fn stop(self: &Arc<Self>) {
        let this = self.clone();
        self.request("disconnect", json!({"terminateDebuggee": true}), move |_| this.finish(None));
        let this = self.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(2));
            this.finish(None);
        });
    }
}

fn read_variable(value: &Value) -> Variable {
    Variable {
        name: value["name"].as_str().unwrap_or_default().to_string(),
        value: value["value"].as_str().unwrap_or_default().to_string(),
        kind: value["type"].as_str().unwrap_or_default().to_string(),
        reference: value["variablesReference"].as_i64().unwrap_or(0),
    }
}

/// Launch arguments from a pack, with run placeholders filled in at every depth.
pub fn launch_arguments(template: &toml::Value, root: &Path, file: Option<&Path>, name: &str) -> Value {
    fn walk(value: Value, fill: &dyn Fn(&str) -> String) -> Value {
        match value {
            Value::String(text) => Value::String(fill(&text)),
            Value::Array(list) => Value::Array(list.into_iter().map(|v| walk(v, fill)).collect()),
            Value::Object(map) => Value::Object(map.into_iter().map(|(k, v)| (k, walk(v, fill))).collect()),
            other => other,
        }
    }
    walk(serde_json::to_value(template).unwrap_or(json!({})), &|text| crate::run::fill(text, root, file, name, false))
}
