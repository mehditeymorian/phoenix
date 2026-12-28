//! Agents, through the Agent Client Protocol. Phoenix is only the client: it shows the conversation, asks
//! before anything runs, routes file edits through open editors, and hands the agent the project's index
//! as MCP tools. Models, prompts, keys and billing stay with the agent the user picked.
use crate::rpc::{Framing, Incoming, Peer};
use anyhow::{Context, Result, anyhow};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub struct AgentSpec {
    pub id: String,
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub note: String,
}

/// Agents worth offering first. Any other ACP command can be added in the settings file.
pub fn known_agents() -> Vec<AgentSpec> {
    let npx = |id: &str, name: &str, package: &str, args: &[&str], needs: &str| AgentSpec {
        id: id.into(),
        name: name.into(),
        command: "npx".into(),
        args: ["-y", package].iter().chain(args).map(|s| s.to_string()).collect(),
        note: needs.into(),
    };
    vec![
        npx("claude", "Claude", "@agentclientprotocol/claude-agent-acp", &[], "Uses your Claude login"),
        npx("codex", "Codex", "@agentclientprotocol/codex-acp", &[], "Uses your ChatGPT login or API key"),
        npx("gemini", "Gemini CLI", "@google/gemini-cli", &["--acp"], "Uses your Google login"),
        npx("copilot", "GitHub Copilot", "@github/copilot", &["--acp"], "Uses your GitHub login"),
        AgentSpec { id: "opencode".into(), name: "OpenCode".into(), command: "opencode".into(), args: vec!["acp".into()], note: "Any provider, including local models".into() },
        AgentSpec { id: "goose".into(), name: "Goose".into(), command: "goose".into(), args: vec!["acp".into()], note: "Any provider, including local models".into() },
    ]
}

#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileChange {
    pub path: PathBuf,
    pub old: Option<String>,
    pub new: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub status: String,
    pub output: String,
    pub locations: Vec<(PathBuf, Option<u32>)>,
    pub changes: Vec<FileChange>,
}

pub enum Event {
    Ready,
    Text(String),
    Thought(String),
    Tool(ToolCall),
    Plan(Vec<(String, String)>),
    /// The agent wants a decision. Answer with `Agent::decide`.
    Permission { request: Value, call: ToolCall, choices: Vec<Choice> },
    /// Reads and writes go through the editor, so unsaved text counts and edits can be undone.
    Read { request: Value, path: PathBuf, line: Option<u32>, limit: Option<u32> },
    Write { request: Value, path: PathBuf, text: String },
    /// The turn is over. `end_turn`, `cancelled`, `refusal`, …
    Finished(String),
    /// Something the user must fix, such as signing in.
    Failed(String),
    Closed,
}

pub struct Agent {
    pub spec: AgentSpec,
    pub pid: u32,
    peer: Arc<Peer>,
    child: Mutex<std::process::Child>,
    session: Mutex<Option<String>>,
    embeds: Mutex<bool>,
}

/// Something attached to a prompt.
#[derive(Debug, Clone, PartialEq)]
pub struct Attachment {
    pub path: PathBuf,
    /// Zero-based, inclusive lines, when only part of the file is meant.
    pub lines: Option<(u32, u32)>,
    pub text: Option<String>,
}

impl Agent {
    /// Starts the agent and opens a session in `root`. `mcp` is the command serving the project's index.
    pub fn start(spec: AgentSpec, root: &Path, mcp: Option<(PathBuf, Vec<String>)>, emit: impl Fn(Event) + Send + Sync + 'static) -> Result<Arc<Self>> {
        let mut child = crate::rpc::spawn(&spec.command, &spec.args, root, &format!("agent-{}", spec.id))?;
        let (stdin, stdout) = (child.stdin.take().context("stdin")?, child.stdout.take().context("stdout")?);
        let emit = Arc::new(emit);
        let events = emit.clone();
        let peer = Peer::start(&spec.id, stdout, stdin, Framing::Lines, move |peer, incoming| match incoming {
            Incoming::Notification { method, params } if method == "session/update" => {
                if let Some(event) = read_update(&params["update"]) {
                    events(event);
                }
            }
            Incoming::Request { id, method, params } => match method.as_str() {
                "session/request_permission" => {
                    let choices = params["options"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|o| Choice {
                            id: o["optionId"].as_str().unwrap_or_default().into(),
                            name: o["name"].as_str().unwrap_or_default().into(),
                            kind: o["kind"].as_str().unwrap_or_default().into(),
                        })
                        .collect();
                    events(Event::Permission { request: id, call: read_call(&params["toolCall"]), choices });
                }
                "fs/read_text_file" => events(Event::Read {
                    request: id,
                    path: params["path"].as_str().unwrap_or_default().into(),
                    line: params["line"].as_u64().map(|n| n as u32),
                    limit: params["limit"].as_u64().map(|n| n as u32),
                }),
                "fs/write_text_file" => events(Event::Write {
                    request: id,
                    path: params["path"].as_str().unwrap_or_default().into(),
                    text: params["content"].as_str().unwrap_or_default().into(),
                }),
                _ => peer.respond(id, Err(anyhow!("{method} is not supported"))),
            },
            Incoming::Notification { .. } => {}
            Incoming::Closed => events(Event::Closed),
        });
        let agent = Arc::new(Self {
            spec,
            pid: child.id(),
            peer,
            child: Mutex::new(child),
            session: Mutex::new(None),
            embeds: Mutex::new(false),
        });
        let servers = match mcp {
            Some((command, args)) => json!([{"name": "phoenix", "command": command, "args": args, "env": []}]),
            None => json!([]),
        };
        let (this, root) = (agent.clone(), root.to_path_buf());
        agent.peer.request(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {"fs": {"readTextFile": true, "writeTextFile": true}, "terminal": false},
                "clientInfo": {"name": "phoenix", "title": "Phoenix", "version": env!("CARGO_PKG_VERSION")}
            }),
            move |result| {
                let info = match result {
                    Ok(info) => info,
                    Err(error) => return emit(Event::Failed(format!("{error:#}"))),
                };
                *this.embeds.lock() = info["agentCapabilities"]["promptCapabilities"]["embeddedContext"] == true;
                let login = info["authMethods"][0]["description"].as_str().or(info["authMethods"][0]["name"].as_str()).map(str::to_string);
                let session = this.clone();
                this.peer.request("session/new", json!({"cwd": root, "mcpServers": servers}), move |result| match result {
                    Ok(result) => {
                        *session.session.lock() = result["sessionId"].as_str().map(str::to_string);
                        // Some agents start in a mode that approves its own actions. Ask first instead.
                        let modes = &result["modes"];
                        let asks = modes["availableModes"].as_array().is_some_and(|m| m.iter().any(|m| m["id"] == "default"));
                        if asks && modes["currentModeId"] != "default" {
                            session.peer.request("session/set_mode", json!({"sessionId": result["sessionId"], "modeId": "default"}), |result| {
                                if let Err(error) = result {
                                    log::warn!("agent mode: {error:#}");
                                }
                            });
                        }
                        emit(Event::Ready);
                    }
                    Err(error) => emit(Event::Failed(match login {
                        Some(login) => format!("{error:#}. Sign in first: {login}"),
                        None => format!("{error:#}"),
                    })),
                });
            },
        );
        Ok(agent)
    }

    pub fn prompt(self: &Arc<Self>, text: &str, attachments: &[Attachment], emit: impl Fn(Event) + Send + 'static) -> Result<()> {
        let session = self.session.lock().clone().context("the agent is still starting")?;
        let embeds = *self.embeds.lock();
        let mut blocks = vec![json!({"type": "text", "text": text})];
        for item in attachments {
            let mut uri = crate::lsp::path_to_uri(&item.path);
            if let Some((from, to)) = item.lines {
                uri.push_str(&format!("#L{}-L{}", from + 1, to + 1));
            }
            let name = item.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            match &item.text {
                Some(text) if embeds => blocks.push(json!({"type": "resource", "resource": {"uri": uri, "mimeType": "text/plain", "text": text}})),
                Some(text) => {
                    blocks.push(json!({"type": "resource_link", "uri": uri, "name": name}));
                    blocks.push(json!({"type": "text", "text": format!("Selected in {}:\n```\n{text}\n```", item.path.display())}));
                }
                None => blocks.push(json!({"type": "resource_link", "uri": uri, "name": name})),
            }
        }
        self.peer.request("session/prompt", json!({"sessionId": session, "prompt": blocks}), move |result| {
            emit(match result {
                Ok(result) => Event::Finished(result["stopReason"].as_str().unwrap_or("end_turn").to_string()),
                Err(error) => Event::Failed(format!("{error:#}")),
            });
        });
        Ok(())
    }

    /// One question to an agent of its own, and its whole answer. It may not run commands or touch files: every such
    /// request is refused, so the answer is text and nothing else.
    pub fn ask_once(spec: AgentSpec, root: &Path, text: &str, limit: std::time::Duration) -> Result<String> {
        let (sender, events) = std::sync::mpsc::channel();
        let agent = Self::start(spec, root, None, {
            let sender = sender.clone();
            move |event| {
                let _ = sender.send(event);
            }
        })?;
        let ends = std::time::Instant::now() + limit;
        let answer = (|| {
            let mut answer = String::new();
            loop {
                let left = ends.checked_duration_since(std::time::Instant::now()).context("the agent took too long")?;
                match events.recv_timeout(left).map_err(|_| anyhow::anyhow!("the agent took too long"))? {
                    Event::Ready => {
                        let sender = sender.clone();
                        agent.prompt(text, &[], move |event| {
                            let _ = sender.send(event);
                        })?;
                    }
                    Event::Text(more) => answer.push_str(&more),
                    Event::Permission { request, choices, .. } => {
                        let no = choices.iter().find(|c| c.kind.starts_with("reject")).map(|c| c.id.clone());
                        agent.decide(request, no.as_deref());
                    }
                    Event::Read { request, .. } => agent.answer_read(request, Err(anyhow::anyhow!("answer from the text given"))),
                    Event::Write { request, .. } => agent.answer_write(request, Err(anyhow::anyhow!("answer with text only"))),
                    Event::Finished(_) => {
                        // Text that arrived just before the end may still be on its way.
                        while let Ok(Event::Text(more)) = events.recv_timeout(std::time::Duration::from_millis(80)) {
                            answer.push_str(&more);
                        }
                        anyhow::ensure!(!answer.trim().is_empty(), "the agent gave no answer");
                        return Ok(answer.trim().to_string());
                    }
                    Event::Failed(error) => anyhow::bail!("{error}"),
                    Event::Closed => anyhow::bail!("the agent stopped"),
                    _ => {}
                }
            }
        })();
        agent.stop();
        answer
    }

    pub fn cancel(&self) {
        if let Some(session) = self.session.lock().clone() {
            self.peer.notify("session/cancel", json!({"sessionId": session}));
        }
    }

    /// Answers a permission request; None means the turn was cancelled.
    pub fn decide(&self, request: Value, choice: Option<&str>) {
        let outcome = match choice {
            Some(id) => json!({"outcome": "selected", "optionId": id}),
            None => json!({"outcome": "cancelled"}),
        };
        self.peer.respond(request, Ok(json!({"outcome": outcome})));
    }

    pub fn answer_read(&self, request: Value, text: Result<String>) {
        self.peer.respond(request, text.map(|text| json!({"content": text})));
    }

    pub fn answer_write(&self, request: Value, result: Result<()>) {
        self.peer.respond(request, result.map(|_| json!({})));
    }

    pub fn stop(&self) {
        let mut child = self.child.lock();
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        self.stop();
    }
}

fn read_update(update: &Value) -> Option<Event> {
    let text = || update["content"]["text"].as_str().map(str::to_string);
    match update["sessionUpdate"].as_str()? {
        "agent_message_chunk" => text().map(Event::Text),
        "agent_thought_chunk" => text().map(Event::Thought),
        "tool_call" | "tool_call_update" => Some(Event::Tool(read_call(update))),
        "plan" => Some(Event::Plan(
            update["entries"]
                .as_array()?
                .iter()
                .map(|e| (e["content"].as_str().unwrap_or_default().to_string(), e["status"].as_str().unwrap_or("pending").to_string()))
                .collect(),
        )),
        _ => None,
    }
}

fn read_call(value: &Value) -> ToolCall {
    let mut call = ToolCall {
        id: value["toolCallId"].as_str().unwrap_or_default().into(),
        title: value["title"].as_str().unwrap_or_default().into(),
        kind: value["kind"].as_str().unwrap_or_default().into(),
        status: value["status"].as_str().unwrap_or_default().into(),
        ..Default::default()
    };
    for item in value["content"].as_array().into_iter().flatten() {
        match item["type"].as_str() {
            Some("diff") => call.changes.push(FileChange {
                path: item["path"].as_str().unwrap_or_default().into(),
                old: item["oldText"].as_str().map(str::to_string),
                new: item["newText"].as_str().unwrap_or_default().into(),
            }),
            Some("content") => call.output.push_str(item["content"]["text"].as_str().unwrap_or_default()),
            _ => {}
        }
    }
    if call.output.is_empty()
        && let Some(command) = value["rawInput"]["command"].as_str()
    {
        call.output = format!("$ {command}");
    }
    for location in value["locations"].as_array().into_iter().flatten() {
        if let Some(path) = location["path"].as_str() {
            call.locations.push((path.into(), location["line"].as_u64().map(|n| n as u32)));
        }
    }
    call
}
