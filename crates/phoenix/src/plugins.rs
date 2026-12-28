//! Runs plugins for a project and draws their windows. What they ask for is answered by the workspace.
use crate::assets::CODE_FONT;
use crate::editor::{Editor, EditorEvent};
use crate::grid::{Grid, Head};
use crate::panels::list_row;
use crate::project::{Project, ProjectEvent};
use crate::theme::Theme;
use crate::ui::*;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use phoenix_core::plugin::{self, Event, Manifest, Panel, Running, Snippet};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Runs a command of a plugin, named `plugin/command`.
#[derive(Clone, PartialEq, Debug, serde::Deserialize, schemars::JsonSchema, Action)]
#[action(namespace = plugins)]
#[serde(deny_unknown_fields)]
pub struct PluginCommand {
    pub name: String,
}

pub enum PluginEvent {
    /// A plugin wants something that needs a window.
    Ask { plugin: String, id: Value, method: String, params: Value },
    Changed,
    Message(String, bool),
    /// Bring a window to the front, by `plugin/panel`.
    Reveal(String),
}

/// What a plugin draws on a line, which counts from 0.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub line: u32,
    pub what: Drawn,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Drawn {
    Color(std::ops::Range<usize>, phoenix_core::pack::Style),
    Note(String),
    /// A run mark in the margin: the command, and words for it.
    Run(String, String),
}

impl Mark {
    fn read(v: &Value) -> Option<Self> {
        let text = |key: &str| v[key].as_str().map(str::to_string);
        let what = if let Some(style) = text("style") {
            Drawn::Color(v["from"].as_u64()? as usize..v["to"].as_u64()? as usize, phoenix_core::pack::Style::named(&style)?)
        } else if let Some(note) = text("note") {
            Drawn::Note(note.chars().take(200).collect())
        } else {
            Drawn::Run(text("run")?, text("title").unwrap_or_default())
        };
        Some(Self { line: (v["line"].as_u64()? as u32).checked_sub(1)?, what })
    }
}

struct Live {
    running: Arc<Running>,
    used: Instant,
    status: String,
}

pub struct Plugins {
    pub list: Vec<(PathBuf, Manifest)>,
    /// Those that come with Phoenix and are not added.
    pub offered: Vec<(PathBuf, Manifest)>,
    live: HashMap<String, Live>,
    /// What each window shows, by `plugin/panel`.
    trees: HashMap<String, Value>,
    /// Windows on screen now, which keep their plugin running.
    pub shown: std::collections::HashSet<String>,
    project: WeakEntity<Project>,
    _idle: Task<()>,
    /// Tells of typing once it pauses.
    typing: Task<()>,
}

/// Abilities of the editor that plugins have switched on.
#[derive(Default, Clone)]
pub struct Features(std::collections::HashSet<String>);
impl Global for Features {}

pub fn has(feature: &str, cx: &App) -> bool {
    cx.try_global::<Features>().is_some_and(|f| f.0.contains(feature))
}

impl EventEmitter<PluginEvent> for Plugins {}

/// Snippets of the user and of every plugin, for the editor.
#[derive(Default)]
pub struct Snippets(pub Vec<Snippet>);
impl Global for Snippets {}

pub fn snippet_file() -> PathBuf {
    phoenix_core::paths::config_dir().join("snippets.toml")
}

/// A number for a panel, since tool windows are told apart by small copyable values.
pub fn panel_id(key: &str) -> u32 {
    key.bytes().fold(0x811c9dc5, |h: u32, b| (h ^ b as u32).wrapping_mul(0x01000193))
}

impl Plugins {
    pub fn new(project: &Entity<Project>, cx: &mut Context<Self>) -> Self {
        cx.subscribe(project, |this: &mut Self, _, event, cx| {
            if let ProjectEvent::Saved(path) = event {
                this.tell("saved", path, false, cx);
            }
            // Files changed on disk, a commit, another branch. Only for those that run already.
            if let ProjectEvent::Files | ProjectEvent::Git = event {
                let ids: Vec<String> = this.list.iter().filter(|(_, m)| this.live.contains_key(&m.id) && m.events.iter().any(|e| e == "files")).map(|(_, m)| m.id.clone()).collect();
                for id in ids {
                    if let Some(live) = this.live.get(&id) {
                        live.running.notify("event", json!({ "name": "files", "path": "" }));
                    }
                }
            }
        })
        .detach();
        let idle = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(60)).await;
                let alive = this.update(cx, |this: &mut Self, cx| {
                    let shown = &this.shown;
                    let quiet: Vec<String> = this.live.iter().filter(|(id, l)| l.used.elapsed() > Duration::from_secs(600) && !shown.iter().any(|s| s.starts_with(&format!("{id}/")))).map(|(id, _)| id.clone()).collect();
                    quiet.into_iter().for_each(|id| this.stop(&id, cx));
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        let mut this = Self { list: Vec::new(), offered: Vec::new(), live: HashMap::new(), trees: HashMap::new(), shown: Default::default(), project: project.downgrade(), _idle: idle, typing: Task::ready(()) };
        this.reload(cx);
        this
    }

    /// Reads the installed plugins again and brings their files and shortcuts in.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        for (_, live) in self.live.drain() {
            cx.background_executor().spawn(async move { live.running.stop() }).detach();
        }
        self.trees.clear();
        self.list = plugin::enabled();
        self.offered = plugin::offered();
        let mut keys = Vec::new();
        for (_, m) in &self.list {
            for a in m.actions.iter().filter(|a| !a.keys.is_empty()) {
                keys.push((a.keys.clone(), PluginCommand { name: format!("{}/{}", m.id, a.id) }));
            }
        }
        cx.set_global(Features(self.list.iter().flat_map(|(_, m)| m.features.clone()).collect()));
        cx.set_global(crate::keymap::PluginKeys(keys));
        crate::keymap::bind(cx);
        #[derive(serde::Deserialize, Default)]
        struct Own {
            #[serde(default)]
            snippet: Vec<Snippet>,
        }
        let own: Own = std::fs::read_to_string(snippet_file()).ok().and_then(|t| toml::from_str(&t).map_err(|e| log::warn!("snippets.toml: {e}")).ok()).unwrap_or_default();
        cx.set_global(Snippets(own.snippet.into_iter().chain(self.list.iter().flat_map(|(_, m)| m.snippets.clone())).collect()));
        cx.emit(PluginEvent::Changed);
        cx.notify();
    }

    pub fn panels(&self) -> impl Iterator<Item = (String, &Panel)> {
        self.list.iter().flat_map(|(_, m)| m.panels.iter().map(move |p| (format!("{}/{}", m.id, p.id), p)))
    }

    pub fn status(&self) -> Vec<String> {
        self.live.values().map(|l| l.status.clone()).filter(|s| !s.is_empty()).collect()
    }

    /// Name, process and whether it runs, for the memory list.
    pub fn processes(&self) -> Vec<(String, u32)> {
        self.live.iter().map(|(id, l)| (self.list.iter().find(|p| p.1.id == *id).map_or(id.clone(), |p| p.1.name.clone()), l.running.pid)).collect()
    }

    pub fn stop(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(live) = self.live.remove(id) {
            cx.background_executor().spawn(async move { live.running.stop() }).detach();
        }
        cx.notify();
    }

    fn start(&mut self, id: &str, cx: &mut Context<Self>) -> Option<Arc<Running>> {
        if let Some(live) = self.live.get_mut(id) {
            live.used = Instant::now();
            return Some(live.running.clone());
        }
        let (folder, manifest) = self.list.iter().find(|p| p.1.id == id)?.clone();
        let root = self.project.upgrade().and_then(|p| p.read(cx).root.clone());
        let (sender, mut events) = futures::channel::mpsc::unbounded();
        let running = match Running::start(&folder, &manifest, root.as_deref(), move |event| { let _ = sender.unbounded_send(event); }) {
            Ok(running) => running,
            Err(error) => {
                cx.emit(PluginEvent::Message(format!("{}: {error:#}", manifest.name), true));
                return None;
            }
        };
        let (id, name) = (id.to_string(), manifest.name.clone());
        self.live.insert(id.clone(), Live { running: running.clone(), used: Instant::now(), status: String::new() });
        let pid = running.pid;
        cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while let Some(event) = events.next().await {
                let _ = this.update(cx, |this, cx| match event {
                    Event::Request { id: request, method, params } => cx.emit(PluginEvent::Ask { plugin: id.clone(), id: request, method, params }),
                    Event::Notice { method, params } => this.on_notice(&id, &name, &method, params, cx),
                    Event::Stopped => {
                        // Gone without being asked to: say so, once.
                        if this.live.get(&id).is_some_and(|l| l.running.pid == pid) {
                            this.live.remove(&id);
                            let log = Running::log(&id);
                            let last = log.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no message").to_string();
                            cx.emit(PluginEvent::Message(format!("{name} stopped: {last}"), true));
                        }
                    }
                });
            }
        })
        .detach();
        Some(running)
    }

    fn on_notice(&mut self, id: &str, name: &str, method: &str, params: Value, cx: &mut Context<Self>) {
        let text = |key: &str| params[key].as_str().unwrap_or_default().to_string();
        match method {
            "message" => cx.emit(PluginEvent::Message(text("text"), params["error"].as_bool().unwrap_or(false))),
            "status" => {
                if let Some(live) = self.live.get_mut(id) {
                    live.status = text("text").chars().take(60).collect();
                }
            }
            "panel/show" => {
                self.trees.insert(format!("{id}/{}", text("id")), params["tree"].clone());
            }
            "decorate" => {
                let Some(project) = self.project.upgrade() else { return };
                let marks = params["items"].as_array().into_iter().flatten().filter_map(Mark::read).collect();
                let path = text("path");
                project.update(cx, |p, cx| p.plugin_marks(id, &path, marks, cx));
            }
            "panel/reveal" => cx.emit(PluginEvent::Reveal(format!("{id}/{}", text("id")))),
            "problems" => {
                let Some(project) = self.project.upgrade() else { return };
                let items = params["items"].as_array().cloned().unwrap_or_default();
                let path = text("path");
                project.update(cx, |p, cx| p.plugin_problems(name, &path, &items, cx));
            }
            other => log::debug!("{id}: unknown message {other}"),
        }
        cx.notify();
    }

    pub fn respond(&self, plugin: &str, id: Value, result: anyhow::Result<Value>) {
        if let Some(live) = self.live.get(plugin) {
            live.running.respond(id, result);
        }
    }

    pub fn command(&mut self, name: &str, context: Value, cx: &mut Context<Self>) {
        let Some((plugin, command)) = name.split_once('/') else { return };
        if let Some(running) = self.start(plugin, cx) {
            running.notify("command", json!({ "id": command, "context": context }));
        }
    }

    pub fn open_panel(&mut self, key: &str, cx: &mut Context<Self>) {
        self.shown.insert(key.to_string());
        if let Some((plugin, panel)) = key.split_once('/')
            && let Some(running) = self.start(plugin, cx)
        {
            running.notify("panel/open", json!({ "id": panel }));
        }
    }

    fn act(&mut self, key: &str, action: &str, value: Value, cx: &mut Context<Self>) {
        let Some((plugin, panel)) = key.split_once('/') else { return };
        if let Some(running) = self.start(plugin, cx) {
            running.notify("panel/action", json!({ "panel": panel, "action": action, "value": value }));
        }
    }

    /// Tells the plugins that listen. One that is not running is started only for a file of its own kind.
    pub fn tell(&mut self, event: &str, path: &Path, start: bool, cx: &mut Context<Self>) {
        let shown = self.project.upgrade().map(|p| p.read(cx).relative(path)).unwrap_or_default();
        let listening: Vec<(String, bool)> = self.list.iter().filter(|(_, m)| m.events.iter().any(|e| e == event)).map(|(_, m)| (m.id.clone(), m.is_for(path))).collect();
        for (id, own) in listening {
            // A running plugin hears of every file it asked for; `changed` comes often, so only of its own.
            if (start && own) || (self.live.contains_key(&id) && (own || event != "changed")) {
                if let Some(running) = self.start(&id, cx) {
                    running.notify("event", json!({ "name": event, "path": shown }));
                }
            }
        }
    }

    pub fn typed(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !self.list.iter().any(|(_, m)| m.is_for(&path)) {
            return;
        }
        self.typing = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(200)).await;
            let _ = this.update(cx, |this, cx| this.tell("changed", &path, true, cx));
        });
    }

    /// Whether a plugin may know how `before`, the start of a line, goes on.
    pub fn completes(&self, path: &Path, before: &str) -> bool {
        self.completing(path, before).is_some()
    }

    fn completing(&self, path: &Path, before: &str) -> Option<String> {
        self.list.iter().find(|(_, m)| m.completes && (m.is_for(path) || m.completes_after.iter().any(|t| before.contains(t.as_str())))).map(|(_, m)| m.id.clone())
    }

    /// Asks it. An answer that takes too long is not waited for.
    pub fn complete(&mut self, path: &Path, before: String, line: u32, cx: &mut Context<Self>) -> Option<Task<Vec<(String, String)>>> {
        let id = self.completing(path, &before)?;
        let shown = self.project.upgrade()?.read(cx).relative(path);
        let running = self.start(&id, cx)?;
        let answer = ask(|reply| running.request("complete", json!({ "path": shown, "before": before, "line": line + 1 }), reply));
        Some(cx.spawn(async move |_, cx| {
            let limit = cx.background_executor().timer(Duration::from_millis(1500));
            match futures::future::select(answer, Box::pin(limit)).await {
                futures::future::Either::Left((Ok(Ok(value)), _)) => value.as_array().into_iter().flatten().filter_map(|v| Some((v["label"].as_str()?.to_string(), v["detail"].as_str().unwrap_or_default().to_string()))).collect(),
                _ => Vec::new(),
            }
        }))
    }

    pub fn close_panel(&mut self, key: &str) {
        if self.shown.remove(key)
            && let Some((plugin, panel)) = key.split_once('/')
            && let Some(live) = self.live.get(plugin)
        {
            live.running.notify("panel/close", json!({ "id": panel }));
        }
    }
}

/// One window of a plugin.
pub struct PluginPanel {
    key: String,
    title: String,
    plugins: Entity<Plugins>,
    fields: BTreeMap<String, (Entity<Editor>, Subscription)>,
    tables: BTreeMap<String, Entity<Grid>>,
    pub focus: FocusHandle,
}

impl PluginPanel {
    pub fn new(key: String, title: String, plugins: Entity<Plugins>, cx: &mut Context<Self>) -> Self {
        cx.observe(&plugins, |_, _, cx| cx.notify()).detach();
        Self { key, title, plugins, fields: BTreeMap::new(), tables: BTreeMap::new(), focus: cx.focus_handle() }
    }

    fn send(&self, action: String, value: Value, cx: &mut Context<Self>) {
        let key = self.key.clone();
        self.plugins.update(cx, |p, cx| p.act(&key, &action, value, cx));
    }

    fn draw(&mut self, node: &Value, id: &str, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::of(cx).clone();
        let text = |key: &str| node[key].as_str().unwrap_or_default().to_string();
        let (action, value) = (node["action"].as_str().map(str::to_string), node["value"].clone());
        let name = SharedString::from(id.to_string());
        let tone = match node["tone"].as_str() { Some("good") => Some(theme.added), Some("bad") => Some(theme.error), Some("waiting") => Some(theme.warning), _ => None };
        let action = action.filter(|a| !a.is_empty());
        let run = |action: String, value: Value| cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| this.send(action.clone(), value.clone(), cx));
        match node["type"].as_str().unwrap_or_default() {
            "text" => div().px(px(8.)).py(px(2.)).when(node["muted"] == true, |d| d.text_color(theme.muted)).when_some(tone, |d, c| d.text_color(c).font_weight(FontWeight::MEDIUM)).child(text("text")).into_any_element(),
            "heading" => div().px(px(8.)).pt(px(8.)).pb(px(2.)).font_weight(FontWeight::SEMIBOLD).truncate().child(text("text")).into_any_element(),
            "markdown" => div().px(px(8.)).py(px(4.)).child(crate::markdown::render(&text("text"), cx)).into_any_element(),
            // With a language it is coloured like a file of that language.
            "code" if !text("language").is_empty() => {
                let packs = self.plugins.read(cx).project.upgrade().map(|p| p.read(cx).packs.clone());
                let fenced = format!("`````{}\n{}\n`````", text("language"), text("text").trim_end_matches('\n'));
                div().px(px(8.)).py(px(4.)).child(crate::markdown::render_with(&fenced, packs.as_deref(), cx)).into_any_element()
            }
            "code" => div().mx(px(8.)).my(px(4.)).p(px(9.)).rounded(px(7.)).bg(theme.hover).font_family(CODE_FONT).text_size(px(12.)).children(text("text").lines().map(|l| div().min_h(px(17.)).child(l.replace('\t', "    "))).collect::<Vec<_>>()).into_any_element(),
            "button" => {
                let base = div().p(px(4.)).flex();
                let button = button(name, text("text"), node["primary"] == true, cx).h(px(26.));
                base.child(match action { Some(a) => button.on_click(run(a, value)), None => button.opacity(0.5) }).into_any_element()
            }
            "check" => {
                let on = node["on"] == true;
                let base = div().id(name).px(px(8.)).py(px(4.)).flex().items_center().gap(px(7.)).cursor_pointer().child(checkbox(SharedString::from(format!("{id}-box")), on, cx)).child(text("text"));
                match action { Some(a) => base.on_click(run(a, value)).into_any_element(), None => base.into_any_element() }
            }
            "row" => {
                let glyph = text("icon");
                let detail = text("detail");
                let tools: Vec<AnyElement> = node["tools"].as_array().into_iter().flatten().enumerate().map(|(i, tool)| {
                    let word = |key: &str| tool[key].as_str().unwrap_or_default().to_string();
                    let (act, value) = (word("action"), value.clone());
                    icon_button(SharedString::from(format!("{id}-{i}")), &word("icon"), word("hint"), cx).size(px(21.)).on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.send(act.clone(), value.clone(), cx)
                    })).into_any_element()
                }).collect();
                let group = SharedString::from(format!("{id}-row"));
                let base = list_row(name, false, cx)
                    .group(group.clone())
                    .pl(px(8. + node["indent"].as_f64().unwrap_or(0.) as f32 * 16.))
                    .when(!glyph.is_empty(), |d| d.child(small_icon(&glyph, tone.unwrap_or(if glyph == "problems" { theme.error } else { theme.muted }))))
                    .child(div().flex_1().min_w(px(0.)).truncate().child(text("text")))
                    .when(!detail.is_empty(), |d| d.child(div().flex_shrink(1.).min_w(px(0.)).truncate().text_size(px(12.)).text_color(theme.faint).child(detail)))
                    .when(!tools.is_empty(), |d| d.relative().child(div().absolute().right(px(3.)).top_0().bottom_0().pl(px(6.)).rounded(px(6.)).bg(theme.island).flex().items_center().gap(px(1.)).invisible().group_hover(group, |s| s.visible()).children(tools)));
                match action { Some(a) => base.on_click(run(a, value)).into_any_element(), None => base.into_any_element() }
            }
            "progress" => {
                let share = node["share"].as_f64().unwrap_or(0.).clamp(0., 1.) as f32;
                div().mx(px(8.)).my(px(6.)).h(px(5.)).rounded_full().bg(theme.hover).child(div().h_full().w(relative(share)).rounded_full().bg(theme.accent)).into_any_element()
            }
            "line" => div().mx(px(8.)).my(px(6.)).h(px(1.)).bg(theme.border).into_any_element(),
            "input" => {
                let key = text("id");
                if !self.fields.contains_key(&key) {
                    let field = Editor::field(text("hint"), window, cx);
                    let start = text("value");
                    if !start.is_empty() {
                        field.update(cx, |f, cx| f.set_value(&start, cx));
                    }
                    let action = action.unwrap_or(key.clone());
                    let subscription = cx.subscribe(&field, move |this: &mut Self, field, event, cx| {
                        if matches!(event, EditorEvent::Confirm) {
                            let text = field.read(cx).text(cx);
                            this.send(action.clone(), json!(text), cx);
                        }
                    });
                    self.fields.insert(key.clone(), (field, subscription));
                }
                div().mx(px(8.)).my(px(4.)).h(px(27.)).px(px(8.)).flex().items_center().rounded(px(6.)).border_1().border_color(theme.border).bg(theme.editor).child(self.fields[&key].0.clone()).into_any_element()
            }
            "table" => {
                let grid = self.tables.entry(id.to_string()).or_insert_with(|| cx.new(Grid::new)).clone();
                let heads: Vec<Head> = node["columns"].as_array().into_iter().flatten().map(|c| Head { name: c.as_str().unwrap_or_default().into(), ..Default::default() }).collect();
                let rows: Vec<Vec<Option<String>>> = node["rows"].as_array().into_iter().flatten().map(|r| r.as_array().into_iter().flatten().map(|v| v.as_str().map(str::to_string)).collect()).collect();
                let height = (rows.len() as f32 * 25. + 30.).min(420.);
                if *grid.read(cx).rows != rows || grid.read(cx).heads.len() != heads.len() {
                    grid.update(cx, |g, cx| g.set(heads, rows, cx));
                }
                div().my(px(4.)).h(px(height)).border_y_1().border_color(theme.border).child(grid).into_any_element()
            }
            kind @ ("bar" | "column") => {
                let children: Vec<AnyElement> = node["children"].as_array().cloned().unwrap_or_default().iter().take(5000).enumerate().map(|(i, c)| self.draw(c, &format!("{id}.{i}"), window, cx)).collect();
                if kind == "bar" { div().flex().flex_wrap().items_center().children(children).into_any_element() } else { div().flex().flex_col().children(children).into_any_element() }
            }
            other => div().px(px(8.)).text_color(theme.faint).child(format!("({other})")).into_any_element(),
        }
    }
}

impl Render for PluginPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tree = self.plugins.read(cx).trees.get(&self.key).cloned();
        let key = self.key.clone();
        let header = panel_header(self.title.clone(), cx).child(icon_button("refresh", "refresh", "Refresh", cx).on_click(cx.listener(move |this, _, _, cx| this.plugins.update(cx, |p, cx| p.open_panel(&key, cx)))));
        let body = match tree {
            Some(tree) => div().id("body").flex_1().min_h(px(0.)).px(px(6.)).pb(px(12.)).text_size(px(13.)).overflow_y_scroll().child(self.draw(&tree, "p", window, cx)).into_any_element(),
            None => empty("Starting…", cx).into_any_element(),
        };
        div().size_full().track_focus(&self.focus).flex().flex_col().child(header).child(body)
    }
}
