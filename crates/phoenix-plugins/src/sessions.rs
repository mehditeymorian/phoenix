//! Agent Sessions: what Claude Code, Codex and Gemini CLI did in this project, read from the files they keep.
//!
//! Those files are internal to each program and change without notice, so everything here is optional: a line that is
//! not understood is skipped, and nothing is ever written.
use crate::kit::{App, Plugin, ago, count, quoted, thousands, ui};
use anyhow::Result;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct Sessions {
    list: Vec<Session>,
    chosen: Option<Session>,
    root: PathBuf,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Session {
    pub agent: String,
    pub id: String,
    pub file: PathBuf,
    pub title: String,
    pub at: u64,
    pub branch: String,
    /// What the user asked, in order, each with the last answer to it.
    pub turns: Vec<(String, String)>,
    /// Files it wrote, with how often.
    pub files: BTreeMap<String, usize>,
    pub commands: usize,
    pub tokens: u64,
}

/// The words in a message: a plain text, or a list of blocks.
fn words(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks.iter().filter(|b| b["type"].as_str().is_none_or(|t| t.to_lowercase().contains("text"))).filter_map(|b| b["text"].as_str().or(b.as_str())).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

/// Text the programs put in the user's mouth: context, reminders, the output of commands.
fn is_machine(text: &str) -> bool {
    let text = text.trim_start();
    text.is_empty() || text.starts_with('<') || text.starts_with("# AGENTS.md") || text.starts_with("Caveat:") || text.starts_with("[Request interrupted") || text.starts_with("This session is being continued")
}

impl Session {
    fn ask(&mut self, text: &str) {
        let text = text.trim();
        if !is_machine(text) && self.turns.last().is_none_or(|t| t.0 != text) {
            self.turns.push((text.to_string(), String::new()));
        }
    }

    fn answer(&mut self, text: &str) {
        if let Some(turn) = self.turns.last_mut().filter(|_| !text.trim().is_empty()) {
            turn.1 = text.trim().to_string();
        }
    }

    fn wrote(&mut self, path: &str) {
        if !path.is_empty() {
            *self.files.entry(path.to_string()).or_default() += 1;
        }
    }

    pub fn claude(&mut self, v: &Value) {
        match v["type"].as_str().unwrap_or_default() {
            "ai-title" | "custom-title" | "summary" => {
                if let Some(title) = ["title", "aiTitle", "customTitle", "summary"].iter().find_map(|k| v[*k].as_str()) {
                    self.title = title.to_string();
                }
            }
            "user" if v["isMeta"] != true && v["isSidechain"] != true => self.ask(&words(&v["message"]["content"])),
            "assistant" if v["isSidechain"] != true => {
                let message = &v["message"];
                self.answer(&words(&message["content"]));
                self.tokens += message["usage"]["output_tokens"].as_u64().unwrap_or(0);
                for block in message["content"].as_array().into_iter().flatten().filter(|b| b["type"] == "tool_use") {
                    match block["name"].as_str().unwrap_or_default() {
                        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => self.wrote(block["input"]["file_path"].as_str().or(block["input"]["notebook_path"].as_str()).unwrap_or_default()),
                        "Bash" => self.commands += 1,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        if let Some(branch) = v["gitBranch"].as_str().filter(|b| !b.is_empty() && *b != "HEAD") {
            self.branch = branch.to_string();
        }
    }

    pub fn codex(&mut self, v: &Value) {
        let p = &v["payload"];
        match (v["type"].as_str().unwrap_or_default(), p["type"].as_str().unwrap_or_default()) {
            ("session_meta", _) => {
                self.id = p["id"].as_str().or(p["session_id"].as_str()).unwrap_or(&self.id).to_string();
                self.branch = p["git"]["branch"].as_str().unwrap_or_default().to_string();
            }
            ("response_item", "message") => match p["role"].as_str() {
                Some("user") => self.ask(&words(&p["content"])),
                Some("assistant") => self.answer(&words(&p["content"])),
                _ => {}
            },
            ("response_item", "function_call" | "custom_tool_call") => {
                let input = p["input"].as_str().or(p["arguments"].as_str()).unwrap_or_default();
                let patch: Vec<String> = input.replace("\\n", "\n").lines().filter_map(|l| ["*** Update File: ", "*** Add File: ", "*** Delete File: "].iter().find_map(|h| l.trim().strip_prefix(h)).map(|p| p.trim_end_matches('"').to_string())).collect();
                if patch.is_empty() { self.commands += 1 } else { patch.iter().for_each(|p| self.wrote(p)) }
            }
            ("event_msg", "item_completed") => {
                let item = &p["item"];
                match item["type"].as_str().unwrap_or_default() {
                    "UserMessage" => self.ask(&words(&item["content"])),
                    "AgentMessage" => self.answer(&words(&item["content"])),
                    "FileChange" => match &item["changes"] {
                        Value::Object(changes) => changes.keys().for_each(|p| self.wrote(p)),
                        Value::Array(changes) => changes.iter().filter_map(|c| c["path"].as_str()).for_each(|p| self.wrote(p)),
                        _ => {}
                    },
                    _ => {}
                }
            }
            ("event_msg", "token_count") => self.tokens = p["info"]["total_token_usage"]["output_tokens"].as_u64().unwrap_or(self.tokens),
            _ => {}
        }
    }

    /// One conversation in one JSON file, or a line of it.
    pub fn gemini(&mut self, v: &Value) {
        if let Some(messages) = v["messages"].as_array() {
            self.id = v["sessionId"].as_str().unwrap_or(&self.id).to_string();
            return messages.iter().for_each(|m| self.gemini(m));
        }
        match v["type"].as_str().unwrap_or_default() {
            "user" => self.ask(&words(&v["content"])),
            "gemini" => {
                self.answer(&words(&v["content"]));
                self.tokens += v["tokens"]["output"].as_u64().unwrap_or(0);
                for call in v["toolCalls"].as_array().into_iter().flatten() {
                    match call["name"].as_str().unwrap_or_default() {
                        "write_file" | "replace" => self.wrote(call["args"]["file_path"].as_str().unwrap_or_default()),
                        "run_shell_command" => self.commands += 1,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn line(&mut self, v: &Value) {
        match self.agent.as_str() { "Claude" => self.claude(v), "Codex" => self.codex(v), _ => self.gemini(v) }
    }

    /// Reads the file, up to `limit` lines of it.
    fn read(&mut self, limit: usize) -> std::io::Result<()> {
        let file = std::fs::File::open(&self.file)?;
        if self.file.extension().is_some_and(|e| e == "json") {
            let v: Value = serde_json::from_reader(BufReader::new(file)).unwrap_or_default();
            self.line(&v);
        } else {
            for line in BufReader::new(file).split(b'\n').take(limit) {
                if let Ok(v) = serde_json::from_slice::<Value>(&line?) { self.line(&v) }
            }
        }
        if self.title.is_empty() {
            self.title = self.turns.first().map(|t| t.0.lines().next().unwrap_or_default().chars().take(140).collect()).unwrap_or_default();
        }
        Ok(())
    }

    /// The command that goes on with it.
    fn resume(&self) -> String {
        match self.agent.as_str() { "Claude" => format!("claude --resume {}", quoted(&self.id)), "Codex" => format!("codex resume {}", quoted(&self.id)), _ => format!("gemini --resume {}", quoted(&self.id)) }
    }
}

fn modified(path: &Path) -> u64 {
    std::fs::metadata(path).ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs())
}

fn listed(folder: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()).collect()
}

/// Claude's name for a project folder.
pub fn slug(root: &Path) -> String {
    root.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// Sessions of one project, the latest first, with only what a list needs.
fn find(root: &Path, home: &Path) -> Vec<Session> {
    let place = |variable: &str, usual: &str| std::env::var_os(variable).map_or_else(|| home.join(usual), PathBuf::from);
    let mut out: Vec<Session> = Vec::new();
    let is_log = |p: &PathBuf| p.extension().is_some_and(|e| e == "jsonl" || e == "json");
    for file in listed(&place("CLAUDE_CONFIG_DIR", ".claude").join("projects").join(slug(root))).into_iter().filter(is_log) {
        let id = file.file_stem().unwrap_or_default().to_string_lossy().to_string();
        out.push(Session { agent: "Claude".into(), id, at: modified(&file), file, ..Default::default() });
    }
    // Codex sorts by day, so its first lines say which project a session was for. Two months are plenty.
    let mut days: Vec<PathBuf> = listed(&place("CODEX_HOME", ".codex").join("sessions")).iter().flat_map(|y| listed(y)).flat_map(|m| listed(&m)).collect();
    days.sort();
    for file in days.iter().rev().take(60).flat_map(|d| listed(d)).filter(is_log) {
        let first = std::fs::File::open(&file).ok().and_then(|f| BufReader::new(f).lines().next()?.ok()).and_then(|l| serde_json::from_str::<Value>(&l).ok());
        if first.is_some_and(|v| v["payload"]["cwd"].as_str().is_some_and(|c| Path::new(c).starts_with(root))) {
            out.push(Session { agent: "Codex".into(), at: modified(&file), file, ..Default::default() });
        }
    }
    use sha2::Digest;
    let hash: String = sha2::Sha256::digest(root.to_string_lossy().as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    let name = root.file_name().unwrap_or_default().to_string_lossy().to_string();
    for folder in [hash, name] {
        for file in listed(&home.join(".gemini/tmp").join(folder).join("chats")).into_iter().filter(is_log) {
            let id = file.file_stem().unwrap_or_default().to_string_lossy().to_string();
            out.push(Session { agent: "Gemini".into(), id, at: modified(&file), file, ..Default::default() });
        }
    }
    out.sort_by_key(|s| std::cmp::Reverse(s.at));
    out.truncate(80);
    out.into_iter().filter_map(|mut s| { s.read(120).ok()?; (!s.turns.is_empty()).then_some(s) }).collect()
}

impl Sessions {
    fn relative<'a>(&self, path: &'a str) -> &'a str {
        path.strip_prefix(&*self.root.to_string_lossy()).map_or(path, |p| p.trim_start_matches('/'))
    }
}

impl Plugin for Sessions {
    fn panel(&mut self, app: &mut App, _: &str) -> Result<Value> {
        self.root = app.root()?;
        if let Some(s) = &self.chosen {
            let mut rows = vec![
                ui::bar(vec![ui::button("All sessions", "back", Value::Null), ui::primary("Go on with it", "resume", Value::Null), ui::button("Copy command", "copy", Value::Null)]),
                ui::heading(&s.title),
                ui::muted([s.agent.clone(), ago(s.at), s.branch.clone(), if s.commands > 0 { count(s.commands, "command") } else { String::new() }, if s.tokens > 0 { format!("{} tokens written", thousands(s.tokens)) } else { String::new() }].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" · ")),
            ];
            if !s.files.is_empty() {
                rows.push(ui::heading(format!("{} written", count(s.files.len(), "file"))));
                let mut files: Vec<_> = s.files.iter().collect();
                files.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
                rows.extend(files.into_iter().take(60).map(|(path, n)| ui::row(self.relative(path), if *n > 1 { format!("{n} times") } else { String::new() }, "file", "open", json!(path))));
            }
            rows.push(ui::heading("What was asked"));
            for (asked, answered) in s.turns.iter().rev().take(40) {
                rows.push(ui::text(asked.chars().take(600).collect::<String>()));
                if !answered.is_empty() {
                    let short: String = answered.chars().take(700).collect();
                    rows.push(json!({ "type": "markdown", "text": if short.len() < answered.len() { short + "…" } else { short } }));
                }
                rows.push(json!({ "type": "line" }));
            }
            return Ok(ui::column(rows));
        }
        if self.list.is_empty() {
            let (root, home) = (self.root.clone(), PathBuf::from(std::env::var_os("HOME").unwrap_or_default()));
            self.list = find(&root, &home);
        }
        if self.list.is_empty() {
            return Ok(ui::column(vec![ui::muted("No sessions of Claude Code, Codex or Gemini CLI were found for this project."), ui::button("Look again", "again", Value::Null)]));
        }
        let mut rows = vec![ui::bar(vec![ui::button("Refresh", "again", Value::Null)])];
        rows.extend(self.list.iter().enumerate().map(|(i, s)| ui::row(&s.title, format!("{} · {}", s.agent, ago(s.at)), "agent", "show", json!(i))));
        Ok(ui::column(rows))
    }

    fn action(&mut self, app: &mut App, name: &str, value: &Value) -> Result<()> {
        match name {
            "show" => {
                let Some(mut s) = value.as_u64().and_then(|i| self.list.get(i as usize)).cloned() else { return Ok(()) };
                app.work(move || {
                    let title = std::mem::take(&mut s.title);
                    (s.turns, s.files, s.commands, s.tokens) = Default::default();
                    let _ = s.read(usize::MAX);
                    if s.title.is_empty() { s.title = title }
                    json!({ "agent": s.agent, "id": s.id, "title": s.title, "at": s.at, "branch": s.branch, "turns": s.turns, "files": s.files, "commands": s.commands, "tokens": s.tokens })
                });
                return Ok(());
            }
            "back" => self.chosen = None,
            "again" => self.list.clear(),
            "open" => return app.open(value.as_str().unwrap_or_default(), None),
            "resume" => return match &self.chosen { Some(s) => app.run(&s.resume()), None => Ok(()) },
            "copy" => { if let Some(s) = &self.chosen { app.copy(&s.resume())?; app.say("Copied") } return Ok(()) }
            _ => {}
        }
        app.show(self, "sessions")
    }

    fn command(&mut self, app: &mut App, _: &str, _: &Value) -> Result<()> {
        (self.chosen, self.list) = (None, Vec::new());
        app.reveal("sessions");
        app.show(self, "sessions")
    }

    fn done(&mut self, app: &mut App, v: Value) -> Result<()> {
        let text = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        self.chosen = Some(Session {
            agent: text("agent"), id: text("id"), title: text("title"), at: v["at"].as_u64().unwrap_or(0), branch: text("branch"), file: PathBuf::new(),
            turns: serde_json::from_value(v["turns"].clone()).unwrap_or_default(), files: serde_json::from_value(v["files"].clone()).unwrap_or_default(),
            commands: v["commands"].as_u64().unwrap_or(0) as usize, tokens: v["tokens"].as_u64().unwrap_or(0),
        });
        app.show(self, "sessions")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(agent: &str, lines: &[Value]) -> Session {
        let mut s = Session { agent: agent.into(), ..Default::default() };
        lines.iter().for_each(|l| s.line(l));
        s
    }

    #[test]
    fn reads_what_each_agent_keeps() {
        assert_eq!(slug(Path::new("/Users/me/my.app_x")), "-Users-me-my-app-x");
        let s = read("Claude", &[
            json!({"type":"user","isMeta":true,"message":{"role":"user","content":"<local-command-caveat>"}}),
            json!({"type":"user","gitBranch":"main","message":{"role":"user","content":"Fix the total"}}),
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"Looking."},{"type":"tool_use","name":"Edit","input":{"file_path":"/p/a.go"}},{"type":"tool_use","name":"Bash","input":{"command":"go test"}}],"usage":{"output_tokens":12}}}),
            json!({"type":"user","message":{"content":[{"type":"tool_result","content":"ok"}]}}),
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"Fixed."}],"usage":{"output_tokens":3}}}),
            json!({"type":"ai-title","title":"Order totals"}),
            json!("not an object"),
        ]);
        assert_eq!((s.title.as_str(), s.branch.as_str(), s.commands, s.tokens), ("Order totals", "main", 1, 15));
        assert_eq!(s.turns, [("Fix the total".to_string(), "Fixed.".to_string())]);
        assert_eq!(s.files.keys().collect::<Vec<_>>(), ["/p/a.go"]);
        let s = read("Codex", &[
            json!({"type":"session_meta","payload":{"id":"x1","cwd":"/p","git":{"branch":"dev"}}}),
            json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>"}]}}),
            json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Add a flag"}]}}),
            json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"UserMessage","content":[{"type":"text","text":"Add a flag"}]}}}),
            json!({"type":"response_item","payload":{"type":"custom_tool_call","name":"apply_patch","input":"*** Begin Patch\n*** Update File: main.rs\n@@\n*** End Patch"}}),
            json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Done"}]}}),
            json!({"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"output_tokens":99}}}}),
        ]);
        assert_eq!((s.id.as_str(), s.branch.as_str(), s.tokens, s.turns.len(), s.turns[0].1.as_str()), ("x1", "dev", 99, 1, "Done"));
        assert_eq!(s.files.keys().collect::<Vec<_>>(), ["main.rs"]);
        let s = read("Gemini", &[json!({"sessionId":"g","messages":[{"type":"user","content":[{"text":"Hi"}]},{"type":"gemini","content":"Hello","tokens":{"output":4},"toolCalls":[{"name":"write_file","args":{"file_path":"b.ts"}}]}]})]);
        assert_eq!((s.id.as_str(), s.turns.len(), s.tokens, s.files.len()), ("g", 1, 4, 1));
    }
}
