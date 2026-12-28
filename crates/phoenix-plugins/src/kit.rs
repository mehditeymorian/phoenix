//! What a plugin written in Rust needs: the message loop, the questions it can ask, and the pieces of a window.
use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};

pub trait Plugin {
    fn command(&mut self, _app: &mut App, _id: &str, _context: &Value) -> Result<()> {
        Ok(())
    }
    /// What a window shows.
    fn panel(&mut self, _app: &mut App, _id: &str) -> Result<Value> {
        Ok(Value::Null)
    }
    fn closed(&mut self, _panel: &str) {}
    fn action(&mut self, _app: &mut App, _name: &str, _value: &Value) -> Result<()> {
        Ok(())
    }
    fn event(&mut self, _app: &mut App, _name: &str, _path: &str) -> Result<()> {
        Ok(())
    }
    fn complete(&mut self, _app: &mut App, _context: &Value) -> Result<Vec<Value>> {
        Ok(Vec::new())
    }
    /// The answer of `App::work`.
    fn done(&mut self, _app: &mut App, _answer: Value) -> Result<()> {
        Ok(())
    }
}

enum In {
    Message(Value),
    Done(Value),
    End,
}

pub struct App {
    pub root: Option<PathBuf>,
    next: i64,
    waiting: VecDeque<In>,
    input: Receiver<In>,
    wake: Sender<In>,
}

pub fn run(mut plugin: impl Plugin) -> Result<()> {
    let (wake, input) = channel();
    let reader = wake.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if let Ok(message) = serde_json::from_str(&line)
                && reader.send(In::Message(message)).is_err()
            {
                return;
            }
        }
        let _ = reader.send(In::End);
    });
    let mut app = App { root: None, next: 1, waiting: VecDeque::new(), input, wake };
    loop {
        let next = match app.waiting.pop_front() {
            Some(next) => next,
            None => app.input.recv()?,
        };
        let result = match next {
            In::End => return Ok(()),
            In::Done(answer) => plugin.done(&mut app, answer),
            In::Message(message) => {
                let params = &message["params"];
                let text = |key: &str| params[key].as_str().unwrap_or_default().to_string();
                match message["method"].as_str().unwrap_or_default() {
                    "start" => {
                        app.root = params["root"].as_str().map(PathBuf::from);
                        Ok(())
                    }
                    "stop" => return Ok(()),
                    "command" => plugin.command(&mut app, &text("id"), &params["context"]),
                    "panel/open" => app.show(&mut plugin, &text("id")),
                    "panel/close" => {
                        plugin.closed(&text("id"));
                        Ok(())
                    }
                    "panel/action" => plugin.action(&mut app, &text("action"), &params["value"]),
                    "event" => plugin.event(&mut app, &text("name"), &text("path")),
                    "complete" => {
                        let items = plugin.complete(&mut app, params);
                        app.send(json!({ "id": message["id"], "result": items.unwrap_or_default() }));
                        Ok(())
                    }
                    _ => Ok(()),
                }
            }
        };
        if let Err(error) = result {
            eprintln!("{error:?}");
            app.fail(format!("{error:#}"));
        }
    }
}

impl App {
    fn send(&self, mut message: Value) {
        message["jsonrpc"] = "2.0".into();
        let mut out = std::io::stdout().lock();
        // A closed pipe means Phoenix is gone, and the reader will end this process.
        let _ = writeln!(out, "{message}");
        let _ = out.flush();
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.send(json!({ "method": method, "params": params }));
    }

    pub fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next;
        self.next += 1;
        self.send(json!({ "id": id, "method": method, "params": params }));
        // Anything else that arrives meanwhile waits its turn.
        loop {
            match self.input.recv()? {
                In::Message(message) if message["id"] == id && message["method"].is_null() => {
                    return match message["error"]["message"].as_str() {
                        Some(error) => Err(anyhow!("{error}")),
                        None => Ok(message["result"].clone()),
                    };
                }
                In::End => {
                    self.waiting.push_back(In::End);
                    return Err(anyhow!("Phoenix is closing"));
                }
                other => self.waiting.push_back(other),
            }
        }
    }

    /// Does something slow beside the loop. Its answer arrives in `Plugin::done`.
    pub fn work(&self, work: impl FnOnce() -> Value + Send + 'static) {
        let wake = self.wake.clone();
        std::thread::spawn(move || wake.send(In::Done(work())));
    }

    /// For a thread that has more than one thing to say.
    pub fn waker(&self) -> impl Fn(Value) -> bool + Send + 'static {
        let wake = self.wake.clone();
        move |value| wake.send(In::Done(value)).is_ok()
    }

    pub fn show(&mut self, plugin: &mut impl Plugin, panel: &str) -> Result<()> {
        let tree = plugin.panel(self, panel)?;
        self.notify("panel/show", json!({ "id": panel, "tree": tree }));
        Ok(())
    }

    /// Brings a window of this plugin to the front.
    pub fn reveal(&self, panel: &str) {
        self.notify("panel/reveal", json!({ "id": panel }));
    }

    pub fn say(&self, text: impl Into<String>) {
        self.notify("message", json!({ "text": text.into(), "error": false }));
    }

    pub fn fail(&self, text: impl Into<String>) {
        self.notify("message", json!({ "text": text.into(), "error": true }));
    }

    pub fn status(&self, text: &str) {
        self.notify("status", json!({ "text": text }));
    }

    pub fn text(&mut self, path: Option<&str>) -> Result<String> {
        Ok(self.call("editor/text", json!({ "path": path }))?.as_str().unwrap_or_default().to_string())
    }

    /// Replaces everything in a file. Only what differs is touched, so carets stay.
    pub fn set_text(&mut self, path: Option<&str>, old: &str, new: &str) -> Result<()> {
        let (from, to, with) = difference(old, new);
        self.call("editor/edit", json!({ "path": path, "edits": [{ "start": from, "end": to, "text": with }] }))?;
        Ok(())
    }

    pub fn open(&mut self, path: &str, line: Option<usize>) -> Result<()> {
        self.call("editor/open", json!({ "path": path, "line": line })).map(|_| ())
    }

    /// Compares a text with a file, or with a second text, in a tab.
    pub fn diff(&mut self, title: &str, path: &str, old: &str, new: Option<&str>) -> Result<()> {
        self.call("editor/diff", json!({ "title": title, "path": path, "old": old, "new": new })).map(|_| ())
    }

    /// Opens a page in the user's browser. Only https.
    pub fn browse(&mut self, address: &str) -> Result<()> {
        self.call("browser/open", json!({ "url": address })).map(|_| ())
    }

    pub fn root(&self) -> Result<PathBuf> {
        self.root.clone().ok_or_else(|| anyhow!("open a project first"))
    }

    /// A new scratch file with this text, for results worth keeping or changing.
    pub fn scratch(&mut self, extension: &str, text: &str) -> Result<()> {
        self.call("editor/scratch", json!({ "extension": extension, "text": text })).map(|_| ())
    }

    pub fn pick(&mut self, title: &str, items: &[(String, String)]) -> Result<Option<usize>> {
        let items: Vec<Value> = items.iter().map(|(label, detail)| json!({ "label": label, "detail": detail })).collect();
        Ok(self.call("ask/pick", json!({ "title": title, "items": items }))?.as_u64().map(|i| i as usize))
    }

    pub fn input(&mut self, title: &str, value: &str) -> Result<Option<String>> {
        Ok(self.call("ask/input", json!({ "title": title, "value": value }))?.as_str().map(str::to_string))
    }

    pub fn confirm(&mut self, title: &str, text: &str, button: &str) -> Result<bool> {
        Ok(self.call("ask/confirm", json!({ "title": title, "text": text, "button": button }))? == true)
    }

    pub fn copy(&mut self, text: &str) -> Result<()> {
        self.call("clipboard/write", json!({ "text": text })).map(|_| ())
    }

    pub fn paste(&mut self) -> Result<String> {
        Ok(self.call("clipboard/read", json!({}))?.as_str().unwrap_or_default().to_string())
    }

    pub fn files(&mut self) -> Result<Vec<String>> {
        Ok(self.call("project/files", json!({}))?.as_array().into_iter().flatten().filter_map(|f| f.as_str().map(str::to_string)).collect())
    }

    /// (path, line from 1, text)
    pub fn search(&mut self, pattern: &str, limit: usize) -> Result<Vec<(String, usize, String)>> {
        let hits = self.call("project/search", json!({ "pattern": pattern, "regex": true, "limit": limit }))?;
        let read = |h: &Value| Some((h["path"].as_str()?.to_string(), h["line"].as_u64()? as usize, h["text"].as_str()?.to_string()));
        Ok(hits.as_array().into_iter().flatten().filter_map(read).collect())
    }

    /// Runs a command in the Run window, where the user sees it and can type into it.
    pub fn run(&mut self, command: &str) -> Result<()> {
        self.call("project/run", json!({ "command": command })).map(|_| ())
    }

    pub fn problems(&self, path: &str, items: Vec<(usize, String, &str)>) {
        let items: Vec<Value> = items.into_iter().map(|(line, message, severity)| json!({ "line": line, "message": message, "severity": severity })).collect();
        self.notify("problems", json!({ "path": path, "items": items }));
    }

    /// Colours a file and puts marks beside its lines. Replaces what this plugin showed there before.
    pub fn decorate(&self, path: &str, marks: Marks) {
        self.notify("decorate", json!({ "path": path, "items": marks.0 }));
    }
}

/// The part that differs, as (start, end, new text), counted in characters.
pub fn difference<'a>(old: &str, new: &'a str) -> (usize, usize, &'a str) {
    let head: usize = old.chars().zip(new.chars()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum();
    let tail: usize = old[head..].chars().rev().zip(new[head..].chars().rev()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum();
    let from = old[..head].chars().count();
    (from, from + old[head..old.len() - tail].chars().count(), &new[head..new.len() - tail])
}

/// Lines count from 1, columns are bytes from 0.
#[derive(Default)]
pub struct Marks(Vec<Value>);

impl Marks {
    /// `style` is one of the names theme files use, such as `keyword`.
    pub fn color(&mut self, line: usize, range: std::ops::Range<usize>, style: &str) {
        if !range.is_empty() {
            self.0.push(json!({ "line": line, "from": range.start, "to": range.end, "style": style }));
        }
    }
    /// A few words after the end of a line.
    pub fn note(&mut self, line: usize, text: impl Into<String>) {
        self.0.push(json!({ "line": line, "note": text.into() }));
    }
    /// A run mark in the margin. Clicking it runs a command of the plugin with the caret on that line.
    pub fn run(&mut self, line: usize, command: &str, title: impl Into<String>) {
        self.0.push(json!({ "line": line, "run": command, "title": title.into() }));
    }
}

/// Pieces of a window.
pub mod ui {
    use serde_json::{Value, json};

    pub fn text(text: impl Into<String>) -> Value {
        json!({ "type": "text", "text": text.into() })
    }
    pub fn muted(text: impl Into<String>) -> Value {
        json!({ "type": "text", "text": text.into(), "muted": true })
    }
    pub fn heading(text: impl Into<String>) -> Value {
        json!({ "type": "heading", "text": text.into() })
    }
    pub fn code(text: impl Into<String>, language: &str) -> Value {
        json!({ "type": "code", "text": text.into(), "language": language })
    }
    pub fn button(text: impl Into<String>, action: &str, value: Value) -> Value {
        json!({ "type": "button", "text": text.into(), "action": action, "value": value })
    }
    pub fn primary(text: impl Into<String>, action: &str, value: Value) -> Value {
        json!({ "type": "button", "text": text.into(), "action": action, "value": value, "primary": true })
    }
    pub fn check(text: impl Into<String>, on: bool, action: &str) -> Value {
        json!({ "type": "check", "text": text.into(), "on": on, "action": action })
    }
    pub fn input(id: &str, hint: &str, value: &str) -> Value {
        json!({ "type": "input", "id": id, "hint": hint, "value": value, "action": id })
    }
    pub fn row(text: impl Into<String>, detail: impl Into<String>, icon: &str, action: &str, value: Value) -> Value {
        json!({ "type": "row", "text": text.into(), "detail": detail.into(), "icon": icon, "action": action, "value": value })
    }
    /// Small buttons that appear on a row under the pointer: (icon, hint, action).
    pub fn tools(mut row: Value, tools: &[(&str, &str, &str)]) -> Value {
        row["tools"] = tools.iter().map(|(icon, hint, action)| json!({ "icon": icon, "hint": hint, "action": action })).collect();
        row
    }
    /// `good`, `bad` or `waiting`.
    pub fn tone(mut piece: Value, tone: &str) -> Value {
        piece["tone"] = tone.into();
        piece
    }
    pub fn indent(mut row: Value, by: usize) -> Value {
        row["indent"] = by.into();
        row
    }
    pub fn bar(children: Vec<Value>) -> Value {
        json!({ "type": "bar", "children": children })
    }
    pub fn column(children: Vec<Value>) -> Value {
        json!({ "type": "column", "children": children })
    }
    pub fn table(columns: &[&str], rows: Vec<Vec<String>>) -> Value {
        json!({ "type": "table", "columns": columns, "rows": rows })
    }
}

/// What a program prints, run in a folder. Its last words are the error when it fails.
pub fn output(folder: &std::path::Path, program: &str, args: &[&str]) -> Result<String> {
    let out = std::process::Command::new(program).args(args).current_dir(folder).stdin(std::process::Stdio::null()).output().map_err(|_| anyhow!("{program} is not installed"))?;
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(anyhow!("{}", text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or(&format!("{program} failed"))));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn fetch(address: &str) -> Option<String> {
    let out = std::process::Command::new("curl").args(["-sSfL", "--max-time", "15", "-H", "User-Agent: phoenix-ide", "--", address]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn seconds_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// `just now`, `5 min ago`, `3 h ago`, `2 days ago`.
pub fn ago(at: u64) -> String {
    match seconds_now().saturating_sub(at) {
        0..=59 => "just now".into(),
        s @ 60..=3599 => format!("{} min ago", s / 60),
        s @ 3600..=86_399 => format!("{} h ago", s / 3600),
        s => count((s / 86_400) as usize, "day") + " ago",
    }
}

/// `2026-12-28T10:00:00Z` as seconds. Good enough for telling how long ago something was.
pub fn instant(text: &str) -> Option<u64> {
    let n = |r: std::ops::Range<usize>| text.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (y, shifted) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * shifted + 2) / 5 + d - 1 - 719_468;
    u64::try_from(days * 86_400 + n(11..13)? * 3600 + n(14..16)? * 60 + n(17..19).unwrap_or(0)).ok()
}

/// 12,345
pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    digits.chars().enumerate().flat_map(|(i, c)| ((digits.len() - i).is_multiple_of(3) && i > 0).then_some(',').into_iter().chain([c])).collect()
}

/// `1 file`, `3 files`.
pub fn count(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

/// A word safe to put into a shell command.
pub fn quoted(text: &str) -> String {
    if !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./:=@%+,".contains(&b)) { text.to_string() } else { format!("'{}'", text.replace('\'', r"'\''")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_difference_is_sent() {
        assert_eq!(difference("aé b c", "aé X c"), (3, 4, "X"));
        assert_eq!(difference("aa", "aaa"), (2, 2, "a"));
        assert_eq!(difference("same", "same"), (4, 4, ""));
        assert_eq!(instant("2026-12-28T10:00:00.123Z"), Some(1_798_452_000));
        assert_eq!((thousands(1234567).as_str(), thousands(12).as_str()), ("1,234,567", "12"));
        assert_eq!(quoted("it's"), r"'it'\''s'");
    }
}
