//! The project's index as MCP tools, so an agent can ask "where is this declared" instead of reading
//! files until it finds out.
//!
//! `phoenix mcp <folder>` speaks MCP on stdio. When the app has that folder open, the command is only a
//! pipe to the app and shares its live index, unsaved text and language servers.
use crate::index::{Index, TextQuery};
use crate::pack::Registry;
use crate::rpc::{Framing, Incoming, Peer};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// What the tools need from their host. The app provides more than the command line can.
pub trait Host: Send + Sync {
    fn index(&self) -> &Arc<Index>;
    fn unsaved(&self) -> HashMap<String, String> {
        HashMap::new()
    }
    /// Problems the language servers currently report, as `path:line: severity: message`.
    fn problems(&self, _path: Option<&str>) -> Option<Vec<String>> {
        None
    }
    /// Exact usages from a language server.
    fn usages(&self, _path: &str, _line: u32, _symbol: &str) -> Option<Result<Vec<(String, u32, String)>>> {
        None
    }
    /// What the user is looking at.
    fn focus(&self) -> Option<String> {
        None
    }
}

pub struct IndexOnly(pub Arc<Index>);

impl Host for IndexOnly {
    fn index(&self) -> &Arc<Index> {
        &self.0
    }
}

fn tools(host: &dyn Host) -> Value {
    let path = json!({"type": "string", "description": "Path relative to the project"});
    let mut tools = vec![
        json!({"name": "find_symbol", "description": "Find declarations (functions, types, methods, constants) by name. Matches initials and parts of names; 'Type.method' narrows by container. Returns path:line. Prefer this to text search when looking for where something is defined.",
            "inputSchema": {"type": "object", "properties": {"query": {"type": "string"}, "types_only": {"type": "boolean"}, "limit": {"type": "integer"}}, "required": ["query"]}}),
        json!({"name": "outline", "description": "List every declaration in a file with its lines, without reading the file.",
            "inputSchema": {"type": "object", "properties": {"path": path}, "required": ["path"]}}),
        json!({"name": "read_symbol", "description": "Read only the source of one declaration, found by exact name.",
            "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}, "path": path}, "required": ["name"]}}),
        json!({"name": "search_text", "description": "Search all project text through the index, including unsaved edits. Supports regular expressions and file masks such as '*.go,!*_test.go'.",
            "inputSchema": {"type": "object", "properties": {"query": {"type": "string"}, "regex": {"type": "boolean"}, "case_sensitive": {"type": "boolean"}, "whole_word": {"type": "boolean"}, "files": {"type": "string"}, "limit": {"type": "integer"}}, "required": ["query"]}}),
        json!({"name": "find_files", "description": "Find files by part of their name or path.",
            "inputSchema": {"type": "object", "properties": {"query": {"type": "string"}, "limit": {"type": "integer"}}, "required": ["query"]}}),
    ];
    tools.push(json!({"name": "check_syntax", "description": "Syntax errors in one file, a folder or the whole project, for every language, without building anything. Fast enough to run after each edit.",
        "inputSchema": {"type": "object", "properties": {"path": {"type": "string", "description": "File or folder, relative to the project. Leave out for everything."}}}}));
    if host.problems(None).is_some() {
        tools.push(json!({"name": "find_usages", "description": "Exact usages of a symbol, resolved by the language server rather than by text. Give the file and line where the symbol appears.",
            "inputSchema": {"type": "object", "properties": {"path": path, "line": {"type": "integer", "description": "1-based"}, "symbol": {"type": "string"}}, "required": ["path", "line", "symbol"]}}));
        tools.push(json!({"name": "problems", "description": "Errors and warnings the language servers report right now, for one file or the whole project. Use after editing.",
            "inputSchema": {"type": "object", "properties": {"path": path}}}));
        tools.push(json!({"name": "editor_focus", "description": "The file, line and selection the user has in front of them.", "inputSchema": {"type": "object", "properties": {}}}));
    }
    json!(tools)
}

pub fn call(host: &dyn Host, name: &str, args: &Value) -> Result<String> {
    let index = host.index();
    let text = |key: &str| args[key].as_str().with_context(|| format!("`{key}` is required"));
    let limit = args["limit"].as_u64().unwrap_or(40).clamp(1, 500) as usize;
    let lines = match name {
        "find_symbol" => index
            .find_symbols(text("query")?, args["types_only"] == true, limit)
            .into_iter()
            .map(|s| {
                let owner = if s.container.is_empty() { String::new() } else { format!("{}.", s.container) };
                format!("{}:{}-{} {} {owner}{}", s.path, s.line + 1, s.end_line + 1, s.kind.label(), s.name)
            })
            .collect(),
        "outline" => index
            .file_symbols(text("path")?)
            .into_iter()
            .map(|s| format!("{}-{} {} {}", s.line + 1, s.end_line + 1, s.kind.label(), s.name))
            .collect(),
        "read_symbol" => {
            let name = text("name")?;
            let (container, name) = name.rsplit_once('.').unwrap_or(("", name));
            let wanted = args["path"].as_str();
            let hits: Vec<_> = index
                .declarations(name)
                .into_iter()
                .filter(|h| wanted.is_none_or(|p| p == h.path) && (container.is_empty() || h.container.contains(container)))
                .collect();
            let unsaved = host.unsaved();
            let mut out = Vec::new();
            for hit in hits.iter().take(3) {
                let source = match unsaved.get(&hit.path) {
                    Some(text) => text.clone(),
                    None => std::fs::read_to_string(index.root.join(&hit.path))?,
                };
                let body: Vec<&str> = source.lines().skip(hit.line as usize).take((hit.end_line - hit.line + 1).min(400) as usize).collect();
                out.push(format!("{}:{}\n{}", hit.path, hit.line + 1, body.join("\n")));
            }
            if hits.len() > 3 {
                out.push(format!("{} more: {}", hits.len() - 3, hits[3..].iter().take(20).map(|h| format!("{}:{}", h.path, h.line + 1)).collect::<Vec<_>>().join(", ")));
            }
            out
        }
        "search_text" => {
            let query = TextQuery {
                pattern: text("query")?.to_string(),
                regex: args["regex"] == true,
                case_sensitive: args["case_sensitive"] == true,
                whole_word: args["whole_word"] == true,
                file_mask: args["files"].as_str().unwrap_or_default().to_string(),
            };
            let (hits, more) = index.search(&query, &host.unsaved(), limit, &AtomicBool::new(false))?;
            let mut lines: Vec<String> = hits.into_iter().map(|h| format!("{}:{}: {}", h.path, h.line + 1, h.text.trim())).collect();
            if more {
                lines.push(format!("(stopped at {limit})"));
            }
            lines
        }
        "find_files" => index.find_files(text("query")?, limit).into_iter().map(|f| f.path).collect(),
        "find_usages" => {
            let line = args["line"].as_u64().context("`line` is required")?.saturating_sub(1) as u32;
            let usages = host.usages(text("path")?, line, text("symbol")?).context("needs the project open in Phoenix")??;
            usages.into_iter().map(|(path, line, text)| format!("{path}:{}: {}", line + 1, text.trim())).collect()
        }
        "check_syntax" => {
            static PACKS: std::sync::OnceLock<Arc<Registry>> = std::sync::OnceLock::new();
            let packs = PACKS.get_or_init(Registry::everything);
            let wanted = args["path"].as_str().unwrap_or_default().trim_start_matches("./").trim_matches('/');
            let files: Vec<PathBuf> = if index.root.join(wanted).is_file() {
                vec![index.root.join(wanted)]
            } else {
                index.files().into_iter().filter(|f| wanted.is_empty() || f.strip_prefix(wanted).is_some_and(|r| r.starts_with('/'))).map(|f| index.root.join(f)).collect()
            };
            let found = crate::check::check_files(packs, &files, &AtomicBool::new(false));
            let count = found.len();
            let mut lines: Vec<String> = found.into_iter().flat_map(|(path, items)| {
                let path = path.strip_prefix(&index.root).unwrap_or(&path).display().to_string();
                items.into_iter().map(move |d| format!("{path}:{}:{}: {}", d.start.line + 1, d.start.column + 1, d.message))
            }).take(200).collect();
            if lines.is_empty() {
                lines.push(format!("No syntax errors in {count} file{}", if count == 1 { "" } else { "s" }));
            }
            lines
        }
        "problems" => host.problems(args["path"].as_str()).context("needs the project open in Phoenix")?,
        "editor_focus" => vec![host.focus().unwrap_or_else(|| "No file is open".into())],
        _ => bail!("unknown tool {name}"),
    };
    Ok(if lines.is_empty() { "No results".into() } else { lines.join("\n") })
}

/// Serves MCP until the other side hangs up.
pub fn serve(reader: impl Read + Send + 'static, writer: impl Write + Send + 'static, host: Arc<dyn Host>) {
    let (sender, receiver) = std::sync::mpsc::channel::<()>();
    let _peer = Peer::start("mcp", reader, writer, Framing::Lines, move |peer, incoming| match incoming {
        Incoming::Request { id, method, params } => match method.as_str() {
            "initialize" => peer.respond(
                id,
                Ok(json!({
                    "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "phoenix", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": "The project's code index. Use find_symbol, outline and read_symbol to go straight to code instead of listing folders and reading whole files."
                })),
            ),
            "tools/list" => peer.respond(id, Ok(json!({"tools": tools(&*host)}))),
            "tools/call" => {
                // Usages may wait for a language server, so calls do not block the reader.
                let (peer, host) = (peer.clone(), host.clone());
                std::thread::spawn(move || {
                    let result = call(&*host, params["name"].as_str().unwrap_or_default(), &params["arguments"]);
                    let failed = result.is_err();
                    let text = result.unwrap_or_else(|error| format!("{error:#}"));
                    peer.respond(id, Ok(json!({"content": [{"type": "text", "text": text}], "isError": failed})));
                });
            }
            "ping" => peer.respond(id, Ok(json!({}))),
            _ => peer.respond(id, Err(anyhow::anyhow!("{method} is not supported"))),
        },
        Incoming::Notification { .. } => {}
        Incoming::Closed => {
            let _ = sender.send(());
        }
    });
    let _ = receiver.recv();
}

fn socket_path(root: &Path) -> PathBuf {
    // Unix socket paths are limited to about 100 bytes, so this uses only the hash.
    let key = crate::paths::project_key(root);
    let hash = key.rsplit('-').next().unwrap_or("0");
    std::env::temp_dir().join(format!("phoenix-{hash}.sock"))
}

/// Lets `phoenix mcp` reach this running app. Only this user can connect.
pub fn listen(root: &Path, host: Arc<dyn Host>) -> Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = socket_path(root);
    let _ = std::fs::remove_file(&path);
    let listener = std::os::unix::net::UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    std::thread::Builder::new().name("mcp".into()).spawn(move || {
        for stream in listener.incoming().flatten() {
            let host = host.clone();
            std::thread::spawn(move || {
                if let Ok(reader) = stream.try_clone() {
                    serve(reader, stream, host);
                }
            });
        }
    })?;
    Ok(path)
}

/// The `phoenix mcp` command.
pub fn run_stdio(root: &Path) -> Result<()> {
    let root = root.canonicalize()?;
    if let Ok(stream) = std::os::unix::net::UnixStream::connect(socket_path(&root)) {
        let mut upstream = stream.try_clone()?;
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut std::io::stdin(), &mut upstream);
            let _ = upstream.shutdown(std::net::Shutdown::Write);
        });
        let mut downstream = stream;
        let mut buffer = [0; 65536];
        let mut out = std::io::stdout();
        loop {
            let read = downstream.read(&mut buffer)?;
            if read == 0 {
                return Ok(());
            }
            out.write_all(&buffer[..read])?;
            out.flush()?;
        }
    }
    let index = Index::open(&root, Registry::open());
    let refresh = index.clone();
    std::thread::spawn(move || {
        loop {
            if let Err(error) = refresh.refresh("since last time") {
                log::warn!("index: {error:#}");
            }
            std::thread::sleep(Duration::from_secs(20));
        }
    });
    serve(std::io::stdin(), std::io::stdout(), Arc::new(IndexOnly(index)));
    Ok(())
}
