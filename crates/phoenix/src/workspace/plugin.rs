//! Answers what plugins ask for, and gives them their windows and commands.
use super::navigate::{glyph, item};
use super::*;
use crate::picker::fixed;
use crate::plugins::{PluginEvent, PluginPanel, Plugins, panel_id};
use phoenix_core::run::Config;
use serde_json::{Value, json};

/// What each caret has selected, in the order of the carets, or the word it is in.
fn chosen(e: &crate::editor::Editor, words: bool, cx: &App) -> Vec<std::ops::Range<usize>> {
    let buffer = e.buffer.read(cx);
    e.selections.iter().map(|s| if words && s.is_empty() { buffer.word_at(s.head) } else { s.range() }).collect()
}

impl Workspace {
    pub(super) fn on_plugin_event(&mut self, plugins: &Entity<Plugins>, event: &PluginEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let PluginEvent::Changed = event {
            // Windows of plugins that are gone close with them.
            let known: Vec<u32> = plugins.read(cx).panels().map(|p| panel_id(&p.0)).collect();
            self.plugin_panels.retain(|id, _| known.contains(id));
            self.tools.close_plugins(&known);
            self.begin_features(cx);
            // Every plugin started over, so windows on screen are asked for again.
            for id in known.into_iter().filter(|id| self.tools.is_open(Tool::Plugin(*id))).collect::<Vec<_>>() {
                self.show_plugin_panel(id, cx);
            }
            let names: Vec<String> = phoenix_core::plugin::installed().into_iter().filter_map(|p| Some(p.1.ok()?.name)).collect();
            self.project.update(cx, |p, cx| p.plugins_changed(&names, cx));
            // Files that are open already are news to a plugin that was just added.
            for path in self.panes.iter().flat_map(|p| &p.tabs).filter_map(|t| if let Tab::Editor { path, .. } = t { Some(path.clone()) } else { None }).collect::<Vec<_>>() {
                self.plugins.update(cx, |p, cx| p.tell("opened", &path, true, cx));
            }
            return cx.notify();
        }
        if self.project.read(cx).front != Some(cx.entity_id()) {
            return;
        }
        if !self.shown {
            // Questions about files are answered; nothing may open or ask in a project that is not in front.
            match event {
                PluginEvent::Ask { plugin, id, method, .. } if method.starts_with("ask/") || ["editor/open", "browser/open", "editor/diff", "editor/scratch", "project/run"].contains(&method.as_str()) => {
                    plugins.read(cx).respond(plugin, id.clone(), Err(anyhow::anyhow!("the project is not in front")));
                    return self.call(cx);
                }
                PluginEvent::Message(_, error) => return if *error { self.call(cx) },
                PluginEvent::Reveal(_) => return self.call(cx),
                _ => {}
            }
        }
        match event {
            PluginEvent::Message(text, error) => self.show_toast(text.clone(), *error, cx),
            PluginEvent::Ask { plugin, id, method, params } => {
                let (plugins, plugin, id) = (plugins.clone(), plugin.clone(), id.clone());
                let reply = move |result: anyhow::Result<Value>, cx: &mut App| plugins.read(cx).respond(&plugin, id.clone(), result);
                self.answer(method, params.clone(), Rc::new(reply), window, cx);
            }
            PluginEvent::Reveal(key) => self.show_tool(Tool::Plugin(panel_id(key)), cx),
            PluginEvent::Changed => {}
        }
    }

    /// What the abilities plugins switch on need: at the start, and when plugins change.
    pub(super) fn begin_features(&mut self, cx: &mut Context<Self>) {
        if crate::plugins::has("vim", cx) {
            crate::vim::load(cx);
        }
        self.fetch_sometimes(cx);
    }

    /// Paths from a plugin are relative to the project unless they are absolute.
    fn plugin_path(&self, path: &str, cx: &App) -> PathBuf {
        self.project.read(cx).root.clone().unwrap_or_default().join(path)
    }

    #[allow(clippy::type_complexity)]
    fn answer(&mut self, method: &str, params: Value, reply: Rc<dyn Fn(anyhow::Result<Value>, &mut App)>, window: &mut Window, cx: &mut Context<Self>) {
        let text = |key: &str| params[key].as_str().map(str::to_string);
        let wrong = |what: &str| Err(anyhow::anyhow!("{what}"));
        match method {
            "editor/text" => {
                let buffer = match text("path") {
                    Some(path) => { let path = self.plugin_path(&path, cx); self.project.update(cx, |p, cx| p.open_buffer(&path, cx)) }
                    None => self.active_editor().map(|e| e.read(cx).buffer.clone()).ok_or_else(|| anyhow::anyhow!("no file is open")),
                };
                let result = buffer.map(|b| json!(b.read(cx).text()));
                reply(result, cx);
            }
            "editor/replace_selection" => {
                let Some(editor) = self.active_editor() else { return reply(wrong("no file is open"), cx) };
                let new = text("text").unwrap_or_default();
                editor.update(cx, |e, cx| {
                    let ranges: Vec<_> = e.selections.iter().map(|s| (s.range(), new.clone())).collect();
                    let placed = e.replace(ranges, false, cx);
                    let selections = placed.into_iter().map(|r| crate::buffer::Selection { anchor: r.start, head: r.end }).collect();
                    e.select(selections, crate::editor::Reveal::Fit, cx);
                });
                reply(Ok(json!(true)), cx);
            }
            // One text for each caret, last given first when there are fewer.
            "editor/replace_selections" | "editor/insert" => {
                let Some(editor) = self.active_editor() else { return reply(wrong("no file is open"), cx) };
                let texts: Vec<String> = params["texts"].as_array().into_iter().flatten().map(|t| t.as_str().unwrap_or_default().to_string()).collect();
                let words = params["words"] == true;
                editor.update(cx, |e, cx| {
                    let ranges = chosen(e, words, cx);
                    let edits: Vec<_> = ranges.into_iter().zip(texts).collect();
                    let insert = method == "editor/insert";
                    let placed = e.replace(edits, false, cx);
                    let selections: Vec<_> = placed.into_iter().map(|r| crate::buffer::Selection { anchor: if insert { r.end } else { r.start }, head: r.end }).collect();
                    if !selections.is_empty() {
                        e.select(selections, crate::editor::Reveal::Fit, cx);
                    }
                });
                reply(Ok(json!(true)), cx);
            }
            "editor/scratch" => {
                let extension: String = text("extension").unwrap_or_default().chars().filter(char::is_ascii_alphanumeric).collect();
                self.scratch_with(if extension.is_empty() { "txt" } else { &extension }, text("text").unwrap_or_default(), window, cx);
                reply(Ok(json!(true)), cx);
            }
            "clipboard/read" => {
                let text = cx.read_clipboard(ClipboardKind::Standard).and_then(|c| c.text()).unwrap_or_default();
                reply(Ok(json!(text)), cx);
            }
            "clipboard/write" => {
                cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(text("text").unwrap_or_default()));
                reply(Ok(json!(true)), cx);
            }
            "editor/edit" => {
                let buffer = match text("path") {
                    Some(path) => { let path = self.plugin_path(&path, cx); self.project.update(cx, |p, cx| p.open_buffer(&path, cx)).ok() }
                    None => self.active_editor().map(|e| e.read(cx).buffer.clone()),
                };
                let Some(buffer) = buffer else { return reply(wrong("no such file"), cx) };
                // Positions count characters, which is what most languages use for strings.
                let content = buffer.read(cx).text().to_string();
                let mut offsets: Vec<usize> = content.char_indices().map(|c| c.0).collect();
                offsets.push(content.len());
                let edits: Option<Vec<_>> = params["edits"].as_array().into_iter().flatten().map(|e| {
                    let at = |key: &str| offsets.get(e[key].as_u64()? as usize).copied();
                    let (start, end) = (at("start")?, at("end")?);
                    (start <= end).then(|| (start..end, e["text"].as_str().unwrap_or_default().to_string()))
                }).collect();
                let Some(mut edits) = edits else { return reply(wrong("a position is outside the text"), cx) };
                edits.sort_by_key(|e| e.0.start);
                if edits.windows(2).any(|w| w[0].0.end > w[1].0.start) {
                    return reply(wrong("two edits overlap"), cx);
                }
                buffer.update(cx, |b, cx| b.edit(edits, &[], false, cx));
                reply(Ok(json!(true)), cx);
            }
            "editor/open" => {
                let path = self.plugin_path(&text("path").unwrap_or_default(), cx);
                let at = params["line"].as_u64().map(|l| Position { line: (l as u32).saturating_sub(1), column: 0 });
                if !path.is_file() {
                    return reply(wrong("no such file"), cx);
                }
                self.open_path(&path, at, false, window, cx);
                reply(Ok(json!(true)), cx);
            }
            "editor/diff" => {
                let path = self.plugin_path(&text("path").unwrap_or_default(), cx);
                let old = text("old").unwrap_or_default().replace("\r\n", "\n");
                let (new, live) = match text("new") {
                    Some(new) => (new.replace("\r\n", "\n"), None),
                    None => match self.project.update(cx, |p, cx| p.open_buffer(&path, cx)) {
                        Ok(buffer) => (buffer.read(cx).text().to_string(), Some(buffer)),
                        Err(error) => return reply(Err(error), cx),
                    },
                };
                self.show_texts(text("title").unwrap_or_default(), path, old, new, live, None, window, cx);
                reply(Ok(json!(true)), cx);
            }
            "browser/open" => {
                let url = text("url").unwrap_or_default();
                if !url.starts_with("https://") {
                    return reply(wrong("only https pages can be opened"), cx);
                }
                cx.open_url(&url);
                reply(Ok(json!(true)), cx);
            }
            "ask/pick" => {
                let answered = Rc::new(std::cell::Cell::new(false));
                let items = params["items"].as_array().into_iter().flatten().enumerate().map(|(i, entry)| {
                    let (reply, answered) = (reply.clone(), answered.clone());
                    item(glyph("right"), entry["label"].as_str().unwrap_or_default(), entry["detail"].as_str().unwrap_or_default(), move |_, cx| {
                        answered.set(true);
                        reply(Ok(json!(i)), cx)
                    })
                });
                let items = items.collect();
                self.pick(&text("title").unwrap_or_default(), "Filter", vec![], 0, "", 520., fixed(items), window, cx);
                self.on_dismiss = Some(Rc::new(move |cx| if !answered.get() { reply(Ok(Value::Null), cx) }));
            }
            "ask/input" => {
                let answered = Rc::new(std::cell::Cell::new(false));
                let (seen, answer) = (answered.clone(), reply.clone());
                self.prompt(&text("title").unwrap_or_default(), &text("value").unwrap_or_default(), "OK", window, cx, move |_, typed, _, cx| {
                    seen.set(true);
                    answer(Ok(json!(typed)), cx)
                });
                self.on_dismiss = Some(Rc::new(move |cx| if !answered.get() { reply(Ok(Value::Null), cx) }));
            }
            "ask/confirm" => {
                let answered = Rc::new(std::cell::Cell::new(false));
                let (seen, answer) = (answered.clone(), reply.clone());
                self.confirm(&text("title").unwrap_or_default(), &text("text").unwrap_or_default(), &text("button").unwrap_or("OK".into()), window, cx, move |_, _, cx| {
                    seen.set(true);
                    answer(Ok(json!(true)), cx)
                });
                self.on_dismiss = Some(Rc::new(move |cx| if !answered.get() { reply(Ok(json!(false)), cx) }));
            }
            "project/files" | "project/search" | "project/symbols" => {
                let Some(index) = self.project.read(cx).index.clone() else { return reply(wrong("no project is open"), cx) };
                let unsaved = self.project.read(cx).unsaved();
                let method = method.to_string();
                let work = cx.background_executor().spawn(async move {
                    let limit = params["limit"].as_u64().unwrap_or(500).min(20_000) as usize;
                    anyhow::Ok(match method.as_str() {
                        "project/files" => json!(index.files()),
                        "project/symbols" => json!(index.find_symbols(params["query"].as_str().unwrap_or_default(), false, limit).into_iter().map(|s| json!({ "name": s.name, "path": s.path, "line": s.line + 1 })).collect::<Vec<_>>()),
                        _ => {
                            let query = phoenix_core::index::TextQuery { pattern: params["pattern"].as_str().unwrap_or_default().into(), regex: params["regex"] == true, case_sensitive: true, ..Default::default() };
                            let (hits, _) = index.search(&query, &unsaved, limit, &Default::default())?;
                            json!(hits.into_iter().map(|h| json!({ "path": h.path, "line": h.line + 1, "text": h.text })).collect::<Vec<_>>())
                        }
                    })
                });
                cx.spawn(async move |_, cx| {
                    let result = work.await;
                    cx.update(|cx| reply(result, cx));
                })
                .detach();
            }
            "project/run" => {
                let command = text("command").unwrap_or_default();
                let Some(cwd) = self.project.read(cx).root.clone().filter(|_| !command.is_empty()) else { return reply(wrong("nothing to run"), cx) };
                let config = Config { name: command.clone(), kind: "task".into(), command, cwd, pack: String::new(), file: None, symbol: String::new() };
                self.run_config(config, false, window, cx);
                reply(Ok(json!(true)), cx);
            }
            other => reply(Err(anyhow::anyhow!("Phoenix does not know {other}")), cx),
        }
    }

    pub fn plugin_command(&mut self, name: &str, cx: &mut Context<Self>) {
        let editor = self.active_editor();
        let context = match &editor {
            Some(editor) => {
                let e = editor.read(cx);
                let buffer = e.buffer.read(cx);
                let at = e.position(cx);
                json!({
                    "path": buffer.path.as_ref().map(|p| self.project.read(cx).relative(p)),
                    "language": buffer.manifest.as_ref().map(|m| m.id.clone()),
                    "line": at.line + 1,
                    "column": at.column + 1,
                    "selection": e.selected_text(cx),
                    "selections": chosen(e, false, cx).into_iter().map(|r| buffer.text()[r].to_string()).collect::<Vec<_>>(),
                    "words": chosen(e, true, cx).into_iter().map(|r| buffer.text()[r].to_string()).collect::<Vec<_>>(),
                })
            }
            None => json!({ "path": null, "language": null, "line": 0, "column": 0, "selection": "" }),
        };
        let name = name.to_string();
        self.plugins.update(cx, |p, cx| p.command(&name, context, cx));
    }

    /// Runs what a plugin marked at the caret or above it. False when there is nothing.
    pub fn run_mark(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(editor) = self.active_editor() else { return false };
        let line = editor.read(cx).position(cx).line;
        let marks = &editor.read(cx).buffer.read(cx).marks;
        let runs = marks.iter().flat_map(|(plugin, all)| all.iter().filter_map(move |m| if let crate::plugins::Drawn::Run(command, _) = &m.what { Some((m.line, format!("{plugin}/{command}"))) } else { None }));
        let found = runs.collect::<Vec<_>>();
        let Some(name) = found.iter().filter(|r| r.0 <= line).max_by_key(|r| r.0).or(found.iter().min_by_key(|r| r.0)).map(|r| r.1.clone()) else { return false };
        self.plugin_command(&name, cx);
        true
    }

    /// Plugins whose window was closed may stop watching.
    pub fn close_plugin_panels(&mut self, cx: &mut Context<Self>) {
        let gone: Vec<String> = self.plugins.read(cx).shown.iter().filter(|key| !self.tools.is_open(Tool::Plugin(panel_id(key)))).cloned().collect();
        if !gone.is_empty() {
            self.plugins.update(cx, |p, _| gone.iter().for_each(|k| p.close_panel(k)));
        }
    }

    pub fn show_plugin_panel(&mut self, id: u32, cx: &mut Context<Self>) {
        let Some((key, title)) = self.plugins.read(cx).panels().find(|p| panel_id(&p.0) == id).map(|(k, p)| (k, p.title.clone())) else { return };
        let plugins = self.plugins.clone();
        self.plugin_panels.entry(id).or_insert_with(|| cx.new(|cx| PluginPanel::new(key.clone(), title, plugins, cx)));
        self.plugins.update(cx, |p, cx| p.open_panel(&key, cx));
    }

    /// Every tool with its icon and name: the built-in ones, then those of plugins.
    pub fn all_tools(&self, cx: &App) -> Vec<(Tool, SharedString, SharedString)> {
        let own = super::view::STRIPES.iter().map(|(t, icon, name)| (*t, SharedString::from(*icon), SharedString::from(*name)));
        let icon = |name: &str| if crate::assets::has_icon(name) { name.to_string() } else { "package".to_string() };
        let mut all: Vec<_> = own.chain(self.plugins.read(cx).panels().map(|(key, p)| (Tool::Plugin(panel_id(&key)), icon(&p.icon).into(), p.title.clone().into()))).collect();
        let usual: Vec<Tool> = all.iter().map(|t: &(Tool, SharedString, SharedString)| t.0).collect();
        all.sort_by_key(|t| self.tools.rank(t.0, usual.iter().position(|u| *u == t.0).unwrap_or(0)));
        all
    }
}
