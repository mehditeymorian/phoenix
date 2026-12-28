//! Plugins. A folder with a `plugin.toml` can add themes, languages and snippets by itself, and commands,
//! windows and problems through a program of its own.
//!
//! That program can be written in anything. It speaks JSON-RPC, one message per line, over its standard
//! input and output. It starts when it is first needed, and whatever it does wrong stays in its process.
use crate::rpc::{Framing, Incoming, Peer};
use anyhow::{Context, Result, bail, ensure};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Raised only when something is removed or changes meaning. Additions keep the number.
pub const API: u32 = 1;

#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    /// The protocol version it was written for.
    #[serde(default = "one")]
    pub api: u32,
    /// The program, started in the plugin's folder. Without one the plugin only brings files.
    #[serde(default)]
    pub command: Vec<String>,
    #[serde(default, rename = "commands")]
    pub actions: Vec<Action>,
    #[serde(default)]
    pub panels: Vec<Panel>,
    /// What to be told about: `saved`, `opened`.
    #[serde(default)]
    pub events: Vec<String>,
    #[serde(default)]
    pub snippets: Vec<Snippet>,
}

fn one() -> u32 {
    1
}

#[derive(Debug, Clone, Deserialize)]
pub struct Action {
    pub id: String,
    pub title: String,
    /// Such as `cmd-alt-t`. `cmd` means Control outside macOS.
    #[serde(default)]
    pub keys: String,
    /// Offer it only in these languages.
    #[serde(default)]
    pub languages: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Panel {
    pub id: String,
    pub title: String,
    /// One of Phoenix's own icons.
    #[serde(default)]
    pub icon: String,
}

/// Text that expands. `$1`, `${2:name}` and `$0` are places to fill in, as in language servers.
#[derive(Debug, Clone, Deserialize)]
pub struct Snippet {
    pub prefix: String,
    #[serde(default)]
    pub title: String,
    pub body: String,
    /// Empty for every language.
    #[serde(default)]
    pub languages: Vec<String>,
}

impl Manifest {
    pub fn read(folder: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(folder.join("plugin.toml")).with_context(|| format!("there is no plugin.toml in {}", folder.display()))?;
        let manifest: Self = toml::from_str(&text)?;
        let plain = |t: &str| !t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        ensure!(plain(&manifest.id), "the id may hold letters, digits, - and _ only");
        ensure!(manifest.api <= API, "{} needs a newer Phoenix", manifest.name);
        Ok(manifest)
    }
}

/// An installed plugin. Ones added from a folder are used in place, so their author can work on them.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Installed {
    pub path: PathBuf,
    pub enabled: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct List {
    #[serde(default)]
    plugin: Vec<Installed>,
}

fn list_file() -> PathBuf {
    crate::paths::config_dir().join("plugins.toml")
}

fn read_list() -> List {
    std::fs::read_to_string(list_file()).ok().and_then(|t| toml::from_str(&t).map_err(|e| log::warn!("plugins.toml: {e}")).ok()).unwrap_or_default()
}

fn write_list(list: &List) -> Result<()> {
    std::fs::create_dir_all(crate::paths::config_dir())?;
    Ok(std::fs::write(list_file(), toml::to_string_pretty(list)?)?)
}

/// Everything installed, with the reason when a plugin cannot be read.
pub fn installed() -> Vec<(Installed, Result<Manifest>)> {
    read_list().plugin.into_iter().map(|p| { let manifest = Manifest::read(&p.path); (p, manifest) }).collect()
}

pub fn enabled() -> Vec<(PathBuf, Manifest)> {
    installed().into_iter().filter(|p| p.0.enabled).filter_map(|(p, m)| Some((p.path, m.ok()?))).collect()
}

pub fn add(folder: &Path) -> Result<Manifest> {
    let folder = folder.canonicalize()?;
    let manifest = Manifest::read(&folder)?;
    let mut list = read_list();
    // One plugin per id: a second copy replaces the first.
    list.plugin.retain(|p| p.path != folder && Manifest::read(&p.path).map_or(true, |m| m.id != manifest.id));
    list.plugin.push(Installed { path: folder, enabled: true });
    write_list(&list)?;
    Ok(manifest)
}

/// Fetches a plugin with git into the settings folder.
pub fn add_from_git(address: &str) -> Result<Manifest> {
    let home = crate::paths::config_dir().join("plugins");
    std::fs::create_dir_all(&home)?;
    let fresh = home.join(format!(".new-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&fresh);
    let output = std::process::Command::new("git").args(["clone", "-q", "--depth", "1", "--", address]).arg(&fresh).env("GIT_TERMINAL_PROMPT", "0").output().context("git is not installed")?;
    if !output.status.success() {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    let manifest = Manifest::read(&fresh).inspect_err(|_| { let _ = std::fs::remove_dir_all(&fresh); })?;
    let target = home.join(&manifest.id);
    let _ = std::fs::remove_dir_all(&target);
    std::fs::rename(&fresh, &target)?;
    add(&target)
}

pub fn set_enabled(path: &Path, on: bool) -> Result<()> {
    let mut list = read_list();
    list.plugin.iter_mut().filter(|p| p.path == path).for_each(|p| p.enabled = on);
    write_list(&list)
}

/// Forgets a plugin. A folder of the user's own is left alone; one Phoenix fetched is deleted.
pub fn remove(path: &Path) -> Result<()> {
    let mut list = read_list();
    list.plugin.retain(|p| p.path != path);
    write_list(&list)?;
    if path.starts_with(crate::paths::config_dir().join("plugins")) {
        std::fs::remove_dir_all(path)?;
    }
    Ok(())
}

pub const KIT: &str = include_str!("../../../plugins/phoenix_plugin.py");

/// Writes a small working plugin to start from.
pub fn create(folder: &Path, name: &str) -> Result<PathBuf> {
    let id: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let id = id.trim_matches('-').to_string();
    ensure!(!id.is_empty(), "give it a name with letters");
    let folder = folder.join(&id);
    ensure!(!folder.exists(), "{} already exists", folder.display());
    std::fs::create_dir_all(&folder)?;
    let quoted = serde_json::to_string(name)?;
    std::fs::write(folder.join("plugin.toml"), format!("id = \"{id}\"\nname = {quoted}\nversion = \"0.1.0\"\ndescription = \"\"\napi = {API}\ncommand = [\"python3\", \"main.py\"]\n\n[[commands]]\nid = \"count\"\ntitle = \"Count Words\"\n\n[[panels]]\nid = \"main\"\ntitle = {quoted}\nicon = \"bulb\"\n"))?;
    std::fs::write(folder.join("phoenix_plugin.py"), KIT)?;
    std::fs::write(folder.join("main.py"), "from phoenix_plugin import app, ui\n\ncounts = []\n\n\n@app.command(\"count\")\ndef count(context):\n    text = context[\"selection\"] or app.text()\n    counts.append((context[\"path\"], len(text.split())))\n    app.message(f\"{counts[-1][1]} words\")\n    app.refresh(\"main\")\n\n\n@app.panel(\"main\")\ndef main():\n    if not counts:\n        return ui.text(\"Run Count Words from Search Everywhere.\")\n    return ui.column(*[ui.row(path, detail=str(n), action=\"open\", value=path) for path, n in counts])\n\n\n@app.action(\"open\")\ndef open_file(path):\n    app.open(path)\n\n\napp.run()\n")?;
    Ok(folder)
}

pub enum Event {
    /// The plugin asks for something. Answer through `Running::respond`.
    Request { id: Value, method: String, params: Value },
    Notice { method: String, params: Value },
    Stopped,
}

pub struct Running {
    pub id: String,
    pub pid: u32,
    peer: Arc<Peer>,
    child: Mutex<std::process::Child>,
}

impl Running {
    pub fn start(folder: &Path, manifest: &Manifest, root: Option<&Path>, emit: impl Fn(Event) + Send + 'static) -> Result<Arc<Self>> {
        let (program, args) = manifest.command.split_first().context("this plugin has no program")?;
        // A program inside the plugin's folder is named relative to it.
        let own = folder.join(program);
        let program = if own.is_file() { own.to_string_lossy().to_string() } else { program.clone() };
        let mut child = crate::rpc::spawn(&program, args, folder, &format!("plugin-{}", manifest.id))?;
        let (stdin, stdout) = (child.stdin.take().context("stdin")?, child.stdout.take().context("stdout")?);
        let pid = child.id();
        let peer = Peer::start(&manifest.id, stdout, stdin, Framing::Lines, move |_, incoming| {
            emit(match incoming {
                Incoming::Request { id, method, params } => Event::Request { id, method, params },
                Incoming::Notification { method, params } => Event::Notice { method, params },
                Incoming::Closed => Event::Stopped,
            })
        });
        peer.notify("start", json!({ "api": API, "root": root, "folder": folder }));
        Ok(Arc::new(Self { id: manifest.id.clone(), pid, peer, child: Mutex::new(child) }))
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.peer.notify(method, params);
    }

    pub fn respond(&self, id: Value, result: Result<Value>) {
        self.peer.respond(id, result);
    }

    /// The end of its error output, for showing what went wrong.
    pub fn log(id: &str) -> String {
        let text = std::fs::read_to_string(crate::paths::cache_dir().join(format!("logs/plugin-{id}.log"))).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        lines[lines.len().saturating_sub(200)..].join("\n")
    }

    pub fn stop(&self) {
        self.peer.notify("stop", Value::Null);
        let mut child = self.child.lock();
        for _ in 0..10 {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.get_mut().kill();
        let _ = self.child.get_mut().wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The examples carry copies of the kit, as any plugin does.
    #[test]
    fn examples_are_complete() {
        let plugins = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
        for name in ["todo-list", "lines"] {
            assert_eq!(Manifest::read(&plugins.join(name)).unwrap().id, name);
            assert_eq!(std::fs::read_to_string(plugins.join(name).join("phoenix_plugin.py")).unwrap(), KIT, "{name} has an old kit");
        }
    }

    #[test]
    fn a_new_plugin_works_at_once() {
        let home = std::env::temp_dir().join(format!("phoenix-plugin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let folder = create(&home, "My First!").unwrap();
        assert!(folder.ends_with("my-first") && create(&home, "My First!").is_err());
        let manifest = Manifest::read(&folder).unwrap();
        assert_eq!((manifest.name.as_str(), manifest.actions[0].id.as_str(), manifest.panels[0].icon.as_str()), ("My First!", "count", "bulb"));
        let (sender, events) = std::sync::mpsc::channel();
        let running = Running::start(&folder, &manifest, None, move |e| { let _ = sender.send(e); }).unwrap();
        let next = || events.recv_timeout(Duration::from_secs(10)).unwrap();
        running.notify("command", json!({"id": "count", "context": {"path": "a.txt", "selection": ""}}));
        // It asks for the text, gets it, then says how many words there are.
        let Event::Request { id, method, .. } = next() else { panic!() };
        assert_eq!(method, "editor/text");
        running.respond(id, Ok(json!("one two three")));
        let Event::Notice { method, params } = next() else { panic!() };
        assert_eq!((method.as_str(), params["text"].as_str()), ("message", Some("3 words")));
        let Event::Notice { method, params } = next() else { panic!() };
        assert_eq!((method.as_str(), params["id"].as_str(), params["tree"]["children"][0]["text"].as_str()), ("panel/show", Some("main"), Some("a.txt")));
        running.stop();
        assert!(matches!(next(), Event::Stopped));
        let _ = std::fs::remove_dir_all(home);
    }
}
