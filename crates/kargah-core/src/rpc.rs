//! JSON-RPC over a pipe or socket, shared by language servers, agents and MCP. One reader thread per
//! connection; no async runtime.
use anyhow::{Context, Result, anyhow, bail};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Framing {
    /// `Content-Length` headers: LSP and DAP.
    Headers,
    /// One JSON value per line: ACP and MCP.
    Lines,
}

pub fn read_message(reader: &mut impl BufRead, framing: Framing) -> Result<Option<Value>> {
    match framing {
        Framing::Lines => loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 {
                return Ok(None);
            }
            // Some programs print a banner before speaking the protocol.
            if line.trim_start().starts_with('{') {
                return Ok(Some(serde_json::from_str(&line)?));
            }
        },
        Framing::Headers => {
            let mut length = None;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line)? == 0 {
                    return Ok(None);
                }
                let line = line.trim_end();
                if line.is_empty() {
                    if length.is_some() {
                        break;
                    }
                    continue;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = Some(value.trim().parse::<usize>().context("bad Content-Length")?);
                }
            }
            let length = length.unwrap_or_default();
            if length > 256 << 20 {
                bail!("message of {length} bytes");
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body)?;
            Ok(Some(serde_json::from_slice(&body)?))
        }
    }
}

pub fn write_message(writer: &mut impl Write, framing: Framing, message: &Value) -> Result<()> {
    let mut body = serde_json::to_vec(message)?;
    match framing {
        Framing::Headers => write!(writer, "Content-Length: {}\r\n\r\n", body.len())?,
        Framing::Lines => body.push(b'\n'),
    }
    writer.write_all(&body)?;
    writer.flush()?;
    Ok(())
}

pub enum Incoming {
    Request { id: Value, method: String, params: Value },
    Notification { method: String, params: Value },
    Closed,
}

type Reply = Box<dyn FnOnce(Result<Value>) + Send>;

pub struct Peer {
    writer: Mutex<Box<dyn Write + Send>>,
    pending: Mutex<HashMap<i64, Reply>>,
    next: AtomicI64,
    framing: Framing,
    closed: AtomicBool,
}

impl Peer {
    pub fn start(
        name: &str,
        reader: impl Read + Send + 'static,
        writer: impl Write + Send + 'static,
        framing: Framing,
        mut handler: impl FnMut(&Arc<Peer>, Incoming) + Send + 'static,
    ) -> Arc<Self> {
        let peer = Arc::new(Self {
            writer: Mutex::new(Box::new(writer)),
            pending: Mutex::new(HashMap::new()),
            next: AtomicI64::new(1),
            framing,
            closed: AtomicBool::new(false),
        });
        let reading = peer.clone();
        let label = name.to_string();
        std::thread::Builder::new()
            .name(format!("rpc {name}"))
            .spawn(move || {
                let mut reader = BufReader::new(reader);
                loop {
                    let mut message = match read_message(&mut reader, framing) {
                        Ok(Some(message)) => message,
                        Ok(None) => break,
                        Err(error) => {
                            log::warn!("{label}: {error:#}");
                            break;
                        }
                    };
                    let id = message.get("id").cloned().filter(|id| !id.is_null());
                    match (message.get("method").and_then(Value::as_str).map(str::to_string), id) {
                        (Some(method), Some(id)) => {
                            handler(&reading, Incoming::Request { id, method, params: message["params"].take() })
                        }
                        (Some(method), None) => {
                            handler(&reading, Incoming::Notification { method, params: message["params"].take() })
                        }
                        (None, Some(id)) => {
                            let reply = id.as_i64().and_then(|id| reading.pending.lock().remove(&id));
                            if let Some(reply) = reply {
                                reply(match message.get("error").filter(|e| !e.is_null()) {
                                    Some(error) => Err(anyhow!(
                                        "{}",
                                        error["message"].as_str().map(str::to_string).unwrap_or_else(|| error.to_string())
                                    )),
                                    None => Ok(message["result"].take()),
                                });
                            }
                        }
                        _ => {}
                    }
                }
                reading.closed.store(true, Ordering::Release);
                let abandoned: Vec<Reply> = reading.pending.lock().drain().map(|(_, reply)| reply).collect();
                for reply in abandoned {
                    reply(Err(anyhow!("{label} stopped")));
                }
                handler(&reading, Incoming::Closed);
            })
            .expect("spawning a thread");
        peer
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    fn send(&self, message: Value) -> Result<()> {
        write_message(&mut *self.writer.lock(), self.framing, &message)
    }

    pub fn request(&self, method: &str, params: Value, reply: impl FnOnce(Result<Value>) + Send + 'static) -> i64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.pending.lock().insert(id, Box::new(reply));
        let sent = self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        if (sent.is_err() || self.is_closed())
            && let Some(reply) = self.pending.lock().remove(&id)
        {
            reply(Err(sent.err().unwrap_or_else(|| anyhow!("connection closed"))));
        }
        id
    }

    /// Waits for the answer. Never call this from a UI thread or from the handler.
    pub fn call(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let (sender, receiver) = std::sync::mpsc::channel();
        let id = self.request(method, params, move |result| {
            let _ = sender.send(result);
        });
        receiver.recv_timeout(timeout).unwrap_or_else(|_| {
            self.pending.lock().remove(&id);
            Err(anyhow!("{method} timed out"))
        })
    }

    pub fn notify(&self, method: &str, params: Value) {
        if let Err(error) = self.send(json!({"jsonrpc": "2.0", "method": method, "params": params})) {
            log::debug!("{method}: {error:#}");
        }
    }

    pub fn respond(&self, id: Value, result: Result<Value>) {
        let message = match result {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": format!("{error:#}")}}),
        };
        if let Err(error) = self.send(message) {
            log::debug!("respond: {error:#}");
        }
    }
}

/// Starts a helper program with pipes and a complete PATH. Its stderr goes to a log file, never to us.
pub fn spawn(program: &str, args: &[String], cwd: &std::path::Path, log_name: &str) -> Result<std::process::Child> {
    use std::process::{Command, Stdio};
    let path = crate::paths::which(program).with_context(|| format!("{program} is not installed"))?;
    let logs = crate::paths::cache_dir().join("logs");
    std::fs::create_dir_all(&logs)?;
    let log = std::fs::File::create(logs.join(format!("{log_name}.log")))?;
    Command::new(path)
        .args(args)
        .current_dir(cwd)
        .env("PATH", crate::paths::child_path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(log)
        .spawn()
        .with_context(|| format!("starting {program}"))
}
