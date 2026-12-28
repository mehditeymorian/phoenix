//! What the commands do: finding things, changing code, running it, git.
use super::*;
use crate::picker::{Item, fixed};
use crate::settings::Settings;
use crate::theme::Theme;
use crate::ui::{ask, file_badge, icon, symbol_badge};
use kargah_core::acp::Attachment;
use kargah_core::index::{FileHit, SymbolHit};
use kargah_core::lsp::Location;
use kargah_core::run::{self, Config};

fn glyph(name: &'static str) -> Rc<dyn Fn(&App) -> AnyElement> {
    Rc::new(move |cx| icon(name, Theme::of(cx).muted).into_any_element())
}

fn item(icon: Rc<dyn Fn(&App) -> AnyElement>, label: impl Into<String>, detail: impl Into<String>, choose: impl Fn(&mut Window, &mut App) + 'static) -> Item {
    Item { icon, label: label.into(), positions: Vec::new(), detail: detail.into(), right: String::new(), mono: false, group: None, choose: Rc::new(choose) }
}

impl Workspace {
    /// Wraps a workspace method so a picker item can call it later.
    fn later(cx: &Context<Self>, act: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static) -> impl Fn(&mut Window, &mut App) + 'static {
        let weak = cx.entity().downgrade();
        move |window, cx| {
            let _ = weak.update(cx, |this, cx| act(this, window, cx));
        }
    }

    // ---------------------------------------------------------------- search everywhere

    /// Tabs: All, Types, Files, Symbols, Actions.
    pub fn search_everywhere(&mut self, tab: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((Overlay::Picker(picker), _)) = &self.overlay {
            // Pressing Shift twice again moves along the tabs.
            return picker.clone().update(cx, |p, cx| p.cycle_tab(1, window, cx));
        }
        let weak = cx.entity().downgrade();
        let project = self.project.clone();
        let recent = self.recent.clone();
        let initial = self.active_editor().map(|e| e.read(cx).selected_text(cx)).filter(|t| !t.is_empty() && t.len() < 60 && !t.contains('\n')).unwrap_or_default();
        let source: Source = Rc::new(move |tab, query, _, cx| {
            let (index, packs, root) = {
                let p = project.read(cx);
                (p.index.clone(), p.packs.clone(), p.root.clone().unwrap_or_default())
            };
            let query = query.trim().to_string();
            // `name:42` jumps to a line.
            let (query, line) = match query.rsplit_once(':') {
                Some((name, line)) if line.chars().all(|c| c.is_ascii_digit()) => (name.to_string(), line.parse::<u32>().ok()),
                _ => (query, None),
            };
            let weak = weak.clone();
            let open = move |path: PathBuf, at: Option<Position>| {
                let weak = weak.clone();
                move |window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |w, cx| w.open_path(&path, at, false, window, cx));
                }
            };
            let actions: Vec<Item> = if (tab == 0 && query.len() > 1) || tab == 4 {
                let mut found: Vec<(i32, Item)> = crate::keymap::commands()
                    .into_iter()
                    .filter_map(|(group, name, action)| {
                        let (score, positions) = kargah_core::fuzzy::matches(&query, name).or_else(|| kargah_core::fuzzy::matches(&query.replace(' ', ""), &name.replace(' ', "")).map(|m| (m.0, Vec::new())))?;
                        let right = crate::dialogs::shortcut(&*action, cx).unwrap_or_default();
                        let run = item(glyph("keyboard"), name, group, move |window, cx| window.dispatch_action(action.boxed_clone(), cx));
                        Some((score, Item { positions, right, ..run }))
                    })
                    .collect();
                found.sort_by_key(|f| std::cmp::Reverse(f.0));
                found.truncate(if tab == 0 { 4 } else { 200 });
                found.into_iter().map(|f| f.1).collect()
            } else {
                Vec::new()
            };
            let file_item = {
                let (packs, root, open) = (packs.clone(), root.clone(), open.clone());
                move |hit: FileHit| {
                    let (dir, name) = hit.path.rsplit_once('/').unwrap_or(("", &hit.path));
                    let cut = hit.path.len() - name.len();
                    let manifest = packs.for_path(Path::new(&hit.path));
                    let at = line.map(|l| Position { line: l.saturating_sub(1), column: 0 });
                    let base = item(Rc::new(move |cx| file_badge(manifest.as_deref(), cx)), name, dir, open(root.join(&hit.path), at));
                    Item { positions: hit.positions.iter().filter_map(|p| p.checked_sub(cut)).collect(), ..base }
                }
            };
            if query.is_empty() && (tab == 0 || tab == 2) {
                let files = recent.iter().map(|p| FileHit { path: p.strip_prefix(&root).unwrap_or(p).to_string_lossy().to_string(), score: 0, positions: Vec::new() });
                return Task::ready(files.take(20).map(file_item).collect());
            }
            let Some(index) = index.filter(|_| tab != 4) else { return Task::ready(actions) };
            let search = cx.background_executor().spawn({
                let query = query.clone();
                async move {
                    let symbols = if tab == 2 { Vec::new() } else { index.find_symbols(&query, tab == 1, if tab == 0 { 40 } else { 150 }) };
                    let files = if tab == 0 || tab == 2 { index.find_files(&query, if tab == 0 { 25 } else { 150 }) } else { Vec::new() };
                    (symbols, files)
                }
            });
            cx.spawn(async move |_| {
                let (symbols, files) = search.await;
                let symbol_item = |s: SymbolHit| {
                    let kind = s.kind;
                    let at = Position { line: s.line, column: s.column };
                    let base = item(Rc::new(move |cx| symbol_badge(kind, cx).into_any_element()), s.name.clone(), s.container.clone(), open(root.join(&s.path), Some(at)));
                    Item { positions: s.positions, mono: true, right: format!("{}:{}", s.path, s.line + 1), ..base }
                };
                let mut all: Vec<(i32, Item)> = symbols.into_iter().map(|s| (s.score, symbol_item(s))).collect();
                all.extend(files.into_iter().map(|f| (f.score, file_item(f))));
                all.sort_by_key(|a| std::cmp::Reverse(a.0));
                all.into_iter().map(|a| a.1).chain(actions).collect()
            })
        });
        self.pick("", "Type a name, initials or an action", vec!["All", "Types", "Files", "Symbols", "Actions"], tab, &initial, 760., source, window, cx);
    }

    pub fn recent_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let packs = self.project.read(cx).packs.clone();
        let current = self.active_path(cx);
        let items = self.recent.iter().filter(|p| Some(*p) != current.as_ref()).map(|path| {
            let relative = self.project.read(cx).relative(path);
            let (dir, name) = relative.rsplit_once('/').unwrap_or(("", &relative));
            let manifest = packs.for_path(path);
            let path = path.clone();
            item(Rc::new(move |cx| file_badge(manifest.as_deref(), cx)), name, dir, Self::later(cx, move |w, window, cx| w.open_path(&path, None, false, window, cx)))
        });
        let items = items.collect();
        self.pick("Recent Files", "Filter", vec![], 0, "", 560., fixed(items), window, cx);
    }

    pub fn file_structure(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else { return };
        let symbols = editor.read(cx).buffer.read(cx).symbols.clone();
        let items = symbols.into_iter().map(|s| {
            let (kind, at, editor) = (s.kind, Position { line: s.line, column: s.column }, editor.clone());
            let base = item(Rc::new(move |cx| symbol_badge(kind, cx).into_any_element()), s.name, s.container, move |_, cx| editor.update(cx, |e, cx| e.go_to(at, cx)));
            Item { mono: true, right: (s.line + 1).to_string(), ..base }
        });
        let items = items.collect();
        self.pick("File Structure", "Filter", vec![], 0, "", 560., fixed(items), window, cx);
    }

    // ---------------------------------------------------------------- code

    pub fn locate(&mut self, method: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else { return };
        let (buffer, head) = (editor.read(cx).buffer.clone(), editor.read(cx).head());
        let word = buffer.read(cx).text()[buffer.read(cx).word_at(head)].to_string();
        let here = (buffer.read(cx).path.clone(), buffer.read(cx).position(head).line);
        let task = self.project.update(cx, |p, cx| p.locate(method, &buffer, head, cx));
        cx.spawn_in(window, async move |this, cx| {
            let found = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if method.ends_with("references") {
                    return this.show_usages(word, found, cx);
                }
                match &found[..] {
                    [] => this.show_toast(if word.is_empty() { "Nothing to go to here".into() } else { format!("No declaration found for {word}") }, false, cx),
                    // Already at the declaration: show who uses it.
                    [one] if method.ends_with("definition") && (Some(&one.path), one.start.line) == (here.0.as_ref(), here.1) => {
                        this.locate("textDocument/references", window, cx)
                    }
                    [one] => this.open_path(&one.path, Some(one.start), true, window, cx),
                    many => this.choose_location(&word, many.to_vec(), window, cx),
                }
            });
        })
        .detach();
    }

    fn choose_location(&mut self, word: &str, found: Vec<Location>, window: &mut Window, cx: &mut Context<Self>) {
        let packs = self.project.read(cx).packs.clone();
        let items = found.into_iter().map(|l| {
            let manifest = packs.for_path(&l.path);
            let text = std::fs::read_to_string(&l.path).ok().and_then(|t| t.lines().nth(l.start.line as usize).map(|s| s.trim().to_string())).unwrap_or_default();
            let right = format!("{}:{}", self.project.read(cx).relative(&l.path), l.start.line + 1);
            let base = item(Rc::new(move |cx| file_badge(manifest.as_deref(), cx)), text, "", Self::later(cx, move |w, window, cx| w.open_path(&l.path, Some(l.start), true, window, cx)));
            Item { mono: true, right, ..base }
        });
        let items = items.collect();
        self.pick(&format!("Choose {word}"), "Filter", vec![], 0, "", 860., fixed(items), window, cx);
    }

    fn show_usages(&mut self, word: String, found: Vec<Location>, cx: &mut Context<Self>) {
        let project = self.project.clone();
        let mut texts: std::collections::HashMap<PathBuf, Vec<String>> = Default::default();
        let hits = found
            .into_iter()
            .map(|l| {
                let lines = texts.entry(l.path.clone()).or_insert_with(|| {
                    let open = project.read(cx).buffer(&l.path).map(|b| b.read(cx).text().to_string());
                    open.or_else(|| std::fs::read_to_string(&l.path).ok()).unwrap_or_default().lines().map(str::to_string).collect()
                });
                let text = lines.get(l.start.line as usize).cloned().unwrap_or_default();
                let start = (l.start.column as usize).min(text.len());
                let end = if l.end.line == l.start.line { (l.end.column as usize).clamp(start, text.len()) } else { text.len() };
                Hit { path: l.path, start: l.start, text, range: start..end }
            })
            .collect();
        self.find.update(cx, |f, cx| f.show(format!("Usages of {word}"), hits, cx));
        self.show_tool(Tool::Find, cx);
    }

    pub fn rename_symbol(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else { return };
        let (buffer, head) = (editor.read(cx).buffer.clone(), editor.read(cx).head());
        let at = buffer.read(cx).position(head);
        let word = buffer.read(cx).text()[buffer.read(cx).word_at(head)].to_string();
        if word.is_empty() {
            return;
        }
        self.prompt(&format!("Rename {word}"), &word, "Rename", window, cx, move |this, name, window, cx| {
            let Some((server, language, document)) = this.project.update(cx, |p, cx| p.session(&buffer, true, cx)) else {
                return this.show_toast("Renaming needs this language's server. See Settings, Languages.".into(), true, cx);
            };
            let answer = ask(|reply| server.rename(language, document, at, name.clone(), reply));
            cx.spawn_in(window, async move |this, cx| {
                let result = answer.await;
                let _ = this.update(cx, |this, cx| match result {
                    Ok(Ok(edit)) => {
                        let files = this.project.update(cx, |p, cx| p.apply_edit(edit, cx));
                        this.show_toast(format!("Renamed in {files} file{}", if files == 1 { "" } else { "s" }), false, cx);
                    }
                    Ok(Err(error)) => this.show_toast(format!("{error:#}"), true, cx),
                    Err(_) => {}
                });
            })
            .detach();
        });
    }

    /// Alt+Enter: fixes and refactorings from the server, and the agent.
    pub fn show_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else { return };
        let buffer = editor.read(cx).buffer.clone();
        let range = editor.read(cx).selections.last().map_or(0..0, |s| s.range());
        let (from, to) = (buffer.read(cx).position(range.start), buffer.read(cx).position(range.end));
        let problems: Vec<_> = buffer.read(cx).diagnostics.iter().filter(|d| d.start.line <= to.line && from.line <= d.end.line).cloned().collect();
        let mut extra = Vec::new();
        if self.agent.read(cx).name() != "an agent" {
            let name = self.agent.read(cx).name();
            if let Some(problem) = problems.first() {
                let message = problem.message.clone();
                extra.push(item(glyph("agent"), format!("Fix with {name}"), message.clone(), Self::later(cx, move |w, window, cx| w.ask_agent(Some(format!("Fix this problem: {message}")), window, cx))));
            }
            extra.push(item(glyph("agent"), format!("Ask {name} about this"), "", Self::later(cx, |w, window, cx| w.ask_agent(None, window, cx))));
        }
        let session = self.project.update(cx, |p, cx| p.session(&buffer, true, cx));
        let raw = problems.iter().map(|d| d.raw.clone()).collect();
        let answer = session.map(|(server, language, document)| {
            let again = server.clone();
            (again, ask(|reply| server.actions(language, document, (from, to), raw, None, reply)))
        });
        cx.spawn_in(window, async move |this, cx| {
            let (server, actions) = match answer {
                Some((server, answer)) => (Some(server), answer.await.ok().and_then(Result::ok).unwrap_or_default()),
                None => (None, Vec::new()),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let mut items: Vec<Item> = Vec::new();
                for action in actions {
                    let fix = action.kind.starts_with("quickfix");
                    let detail = action.kind.split('.').next().unwrap_or_default().to_string();
                    let (server, title) = (server.clone().unwrap(), action.title.clone());
                    let run = Self::later(cx, move |_, window, cx| {
                        let answer = ask(|reply| server.run_action(action.clone(), reply));
                        cx.spawn_in(window, async move |this, cx| {
                            if let Ok(Ok(edit)) = answer.await {
                                let _ = this.update(cx, |this, cx| this.project.update(cx, |p, cx| p.apply_edit(edit, cx)));
                            }
                        })
                        .detach();
                    });
                    items.push(item(glyph(if fix { "bulb" } else { "settings" }), title, if fix { String::new() } else { detail }, run));
                }
                items.extend(extra);
                if items.is_empty() {
                    return this.show_toast("No actions here".into(), false, cx);
                }
                this.pick("Context Actions", "Filter", vec![], 0, "", 560., fixed(items), window, cx);
            });
        })
        .detach();
    }

    pub fn reformat(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else { return };
        let buffer = editor.read(cx).buffer.clone();
        let Some((server, language, document)) = self.project.update(cx, |p, cx| p.session(&buffer, true, cx)) else {
            return self.show_toast("No formatter for this file. See Settings, Languages.".into(), false, cx);
        };
        let (tab, hard) = buffer.read(cx).manifest.as_ref().map_or((4, false), |m| (m.indent, m.hard_tabs));
        let answer = ask(|reply| server.format(language, document, tab, hard, reply));
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(Ok(edits)) if !edits.is_empty() => editor.update(cx, |e, cx| e.apply_text_edits(&edits, cx)),
                Ok(Err(error)) => this.show_toast(format!("{error:#}"), true, cx),
                _ => this.show_toast("Already formatted".into(), false, cx),
            });
        })
        .detach();
    }

    pub fn optimize_imports(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else { return };
        let buffer = editor.read(cx).buffer.clone();
        let Some((server, language, document)) = self.project.update(cx, |p, cx| p.session(&buffer, true, cx)) else { return };
        let zero = Position::default();
        let answer = ask(|reply| server.actions(language, document, (zero, zero), Vec::new(), Some("source.organizeImports"), reply));
        cx.spawn(async move |this, cx| {
            let Some(action) = answer.await.ok().and_then(Result::ok).and_then(|a| a.into_iter().next()) else { return };
            if let Ok(Ok(edit)) = ask(|reply| server.run_action(action, reply)).await {
                let _ = this.update(cx, |this, cx| this.project.update(cx, |p, cx| p.apply_edit(edit, cx)));
            }
        })
        .detach();
    }

    pub fn go_to_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else { return };
        let line = editor.read(cx).position(cx).line + 1;
        self.prompt("Go to Line", &line.to_string(), "Go", window, cx, move |_, text, _, cx| {
            let mut parts = text.split(':').map(|n| n.trim().parse::<u32>().unwrap_or(1).saturating_sub(1));
            let at = Position { line: parts.next().unwrap_or(0), column: parts.next().unwrap_or(0) };
            editor.update(cx, |e, cx| e.go_to(at, cx));
        });
    }

    pub fn ask_agent(&mut self, question: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let attachment = self.active_editor().and_then(|editor| {
            let editor = editor.read(cx);
            let buffer = editor.buffer.read(cx);
            let range = editor.selections.last()?.range();
            let (from, to) = (buffer.position(range.start).line, buffer.position(range.end).line);
            let text = buffer.text()[buffer.line_range(from as usize).start..buffer.line_range(to as usize).end].to_string();
            Some(Attachment { path: buffer.path.clone()?, lines: Some((from, to)), text: Some(text) })
        });
        self.show_tool(Tool::Agent, cx);
        self.agent.update(cx, |agent, cx| match (question, attachment) {
            (Some(question), attachment) => agent.ask_about(question, attachment.into_iter().collect(), cx),
            (None, Some(attachment)) => agent.attach(attachment, cx),
            _ => {}
        });
        let focus = self.agent.read(cx).input.read(cx).focus.clone();
        window.focus(&focus, cx);
    }

    // ---------------------------------------------------------------- running

    pub fn run_config(&mut self, config: Config, debug: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.save_everything(cx);
        self.project.update(cx, |p, cx| {
            p.run = Some(config.clone());
            if !p.runs.iter().any(|r| r.command == config.command) {
                p.runs.insert(0, config.clone());
            }
            cx.notify();
        });
        if debug {
            if !self.project.read(cx).can_debug(&config) {
                return self.show_toast(format!("{} cannot be debugged with the installed packs", config.name), true, cx);
            }
            self.debug.update(cx, |d, _| d.clear());
            self.show_tool(Tool::Debug, cx);
            return self.project.update(cx, |p, cx| p.start_debugging(config, cx));
        }
        match Terminal::open(config.name.clone(), Some(&config.command), &config.cwd, cx) {
            Ok(terminal) => {
                self.watch_terminal(&terminal, window, cx);
                // Running the same thing again replaces its tab.
                match self.runs.iter().position(|r| r.read(cx).title == config.name) {
                    Some(at) => {
                        self.runs[at] = terminal;
                        self.run = at;
                    }
                    None => {
                        self.runs.push(terminal);
                        self.run = self.runs.len() - 1;
                    }
                }
                self.show_tool(Tool::Run, cx);
            }
            Err(error) => self.show_toast(format!("Could not run: {error:#}"), true, cx),
        }
    }

    pub fn run_selected(&mut self, debug: bool, window: &mut Window, cx: &mut Context<Self>) {
        match self.project.read(cx).run.clone() {
            Some(config) => self.run_config(config, debug, window, cx),
            None => self.choose_run(window, cx),
        }
    }

    fn config_at(&self, editor: &Entity<Editor>, line: u32, cx: &App) -> Option<Config> {
        let buffer = editor.read(cx).buffer.read(cx);
        let runnable = buffer.runnables.iter().rev().find(|r| r.line <= line)?;
        let root = self.project.read(cx).root.clone().or_else(|| buffer.path.as_ref()?.parent().map(Path::to_path_buf))?;
        run::for_symbol(buffer.manifest.as_ref()?, &runnable.kind, &root, buffer.path.as_ref()?, &runnable.name)
    }

    pub fn run_here(&mut self, debug: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else { return };
        let line = editor.read(cx).position(cx).line;
        match self.config_at(&editor, line, cx) {
            Some(config) => self.run_config(config, debug, window, cx),
            None => self.show_toast("Nothing to run at the caret".into(), false, cx),
        }
    }

    pub(super) fn run_menu(&mut self, editor: &Entity<Editor>, line: u32, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(config) = self.config_at(editor, line, cx) else { return };
        let mut items = vec![MenuItem::new(format!("Run {}", config.name), {
            let config = config.clone();
            move |w, window, cx| w.run_config(config.clone(), false, window, cx)
        })];
        if self.project.read(cx).can_debug(&config) {
            items.push(MenuItem::new(format!("Debug {}", config.name), move |w, window, cx| w.run_config(config.clone(), true, window, cx)));
        }
        self.show_menu(at, items, window, cx);
    }

    pub fn choose_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut items: Vec<Item> = self
            .project
            .read(cx)
            .runs
            .iter()
            .map(|config| {
                let (name, command, config) = (config.name.clone(), config.command.clone(), config.clone());
                item(glyph("play"), name, command, Self::later(cx, move |w, window, cx| w.run_config(config.clone(), false, window, cx)))
            })
            .collect();
        items.push(item(glyph("terminal"), "Run a command…", "", Self::later(cx, |w, window, cx| {
            w.prompt("Run a command", "", "Run", window, cx, |w, command, window, cx| {
                let Some(cwd) = w.project.read(cx).root.clone().filter(|_| !command.trim().is_empty()) else { return };
                let config = Config { name: command.clone(), kind: "task".into(), command, cwd, pack: String::new(), file: None, symbol: String::new() };
                w.run_config(config, false, window, cx);
            })
        })));
        self.pick("Run", "Filter", vec![], 0, "", 620., fixed(items), window, cx);
    }

    pub fn stop_run(&mut self, cx: &mut Context<Self>) {
        if self.project.read(cx).debug.is_some() {
            return self.project.update(cx, |p, cx| p.stop_debugging(cx));
        }
        if let Some(run) = self.runs.get(self.run) {
            run.read(cx).interrupt();
        }
    }

    // ---------------------------------------------------------------- git

    pub fn branches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.project.read(cx).repo.clone() else {
            return self.show_toast("This folder is not a git repository".into(), false, cx);
        };
        let list = cx.background_executor().spawn(async move { repo.branches().unwrap_or_default() });
        cx.spawn_in(window, async move |this, cx| {
            let branches = list.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let git = this.project.read(cx).git.clone();
                let sync = match (git.ahead, git.behind) {
                    (0, 0) => String::new(),
                    (up, 0) => format!("{up} to push"),
                    (0, down) => format!("{down} to pull"),
                    (up, down) => format!("{up} to push, {down} to pull"),
                };
                let mut items = vec![
                    item(glyph("pull"), "Update project", "git pull", Self::later(cx, |w, _, cx| w.pull(cx))),
                    item(glyph("push"), "Push", sync, Self::later(cx, |w, _, cx| w.push(cx))),
                    item(glyph("plus"), "New branch…", "", Self::later(cx, |w, window, cx| {
                        w.prompt("New branch", "", "Create", window, cx, |w, name, _, cx| {
                            let done = format!("Now on {name}");
                            w.project.update(cx, |p, cx| p.git_command(done, move |repo| repo.create_branch(name.trim()), cx)).detach();
                        })
                    })),
                ];
                items.extend(branches.into_iter().map(|(name, current)| {
                    let branch = name.clone();
                    let base = item(glyph(if current { "check" } else { "branch" }), name, if current { "current" } else { "" }, Self::later(cx, move |w, _, cx| {
                        if current {
                            return;
                        }
                        w.save_everything(cx);
                        let (branch, done) = (branch.clone(), format!("Now on {branch}"));
                        w.project.update(cx, |p, cx| p.git_command(done, move |repo| repo.checkout(&branch), cx)).detach();
                    }));
                    Item { mono: true, ..base }
                }));
                this.pick("Git Branches", "Filter", vec![], 0, "", 520., fixed(items), window, cx);
            });
        })
        .detach();
    }

    pub fn push(&mut self, cx: &mut Context<Self>) {
        self.project.update(cx, |p, cx| p.git_command("Pushed".into(), |repo| repo.push(), cx)).detach();
    }

    pub fn pull(&mut self, cx: &mut Context<Self>) {
        self.save_everything(cx);
        self.project.update(cx, |p, cx| p.git_command("Up to date".into(), |repo| repo.pull(), cx)).detach();
    }

    fn diff_live(&mut self, revision: &str, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.project.read(cx).repo.clone() else { return };
        let full = repo.root.join(path);
        let old = repo.text_at(revision, path).unwrap_or_default();
        let live = if full.exists() { self.project.update(cx, |p, cx| p.open_buffer(&full, cx)).ok() } else { None };
        let new = live.as_ref().map(|b| b.read(cx).text().to_string()).unwrap_or_default();
        let name = path.rsplit('/').next().unwrap_or(path).to_string();
        let project = self.project.clone();
        let view = cx.new(|cx| DiffView::new(name, full, old, new, live, &project, cx));
        self.open_diff(view, window, cx);
    }

    pub fn diff_with_head(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.diff_live("HEAD", path, window, cx);
    }

    pub fn diff_since(&mut self, snapshot: &str, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.diff_live(snapshot, path, window, cx);
    }

    pub fn diff_commit(&mut self, hash: &str, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.project.read(cx).repo.clone() else { return };
        let old = repo.text_at(&format!("{hash}^"), path).unwrap_or_default();
        let new = repo.text_at(hash, path).unwrap_or_default();
        let name = format!("{} at {}", path.rsplit('/').next().unwrap_or(path), &hash[..8.min(hash.len())]);
        let (project, full) = (self.project.clone(), repo.root.join(path));
        let view = cx.new(|cx| DiffView::new(name, full, old, new, None, &project, cx));
        self.open_diff(view, window, cx);
    }

    fn relative_to_repo(&self, cx: &App) -> Option<String> {
        let repo = self.project.read(cx).repo.clone()?;
        Some(self.active_path(cx)?.strip_prefix(&repo.root).ok()?.to_string_lossy().to_string())
    }

    pub fn show_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.relative_to_repo(cx) {
            self.diff_with_head(&path, window, cx);
        }
    }

    pub fn file_history(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = self.relative_to_repo(cx) {
            self.log.update(cx, |l, cx| l.show(Some(path), cx));
            self.show_tool(Tool::Git, cx);
        }
    }

    pub fn annotate(&mut self, cx: &mut Context<Self>) {
        let (Some(editor), Some(repo), Some(path)) = (self.active_editor(), self.project.read(cx).repo.clone(), self.active_path(cx)) else { return };
        if editor.read(cx).blame.is_some() {
            return editor.update(cx, |e, cx| {
                e.blame = None;
                cx.notify();
            });
        }
        let work = cx.background_executor().spawn(async move { repo.blame(&path) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(lines) => editor.update(cx, |e, cx| {
                    e.blame = Some(lines);
                    cx.notify();
                }),
                Err(error) => this.show_toast(format!("{error:#}"), true, cx),
            });
        })
        .detach();
    }

    // ---------------------------------------------------------------- files

    pub fn create_path(&mut self, folder: PathBuf, dir: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt(if dir { "New Folder" } else { "New File" }, "", "Create", window, cx, move |this, name, window, cx| {
            let name = name.trim().trim_matches('/');
            if name.is_empty() {
                return;
            }
            let path = folder.join(name);
            let make = || -> std::io::Result<()> {
                if dir {
                    return std::fs::create_dir_all(&path);
                }
                std::fs::create_dir_all(path.parent().unwrap_or(&folder))?;
                std::fs::OpenOptions::new().write(true).create_new(true).open(&path).map(|_| ())
            };
            match make() {
                Ok(()) => {
                    this.project.update(cx, |_, cx| cx.emit(ProjectEvent::Files));
                    if !dir {
                        this.open_path(&path, None, false, window, cx);
                    }
                }
                Err(error) => this.show_toast(format!("Could not create {name}: {error}"), true, cx),
            }
        });
    }

    pub fn rename_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
        self.prompt(&format!("Rename {name}"), &name, "Rename", window, cx, move |this, name, window, cx| {
            let target = path.with_file_name(name.trim());
            if name.trim().is_empty() || target == path {
                return;
            }
            if target.exists() {
                return this.show_toast(format!("{} already exists", name.trim()), true, cx);
            }
            this.save_open_under(&path, cx);
            match std::fs::rename(&path, &target) {
                Ok(()) => {
                    this.close_under(&path, window, cx);
                    this.project.update(cx, |_, cx| cx.emit(ProjectEvent::Files));
                    if target.is_file() {
                        this.open_path(&target, None, false, window, cx);
                    }
                }
                Err(error) => this.show_toast(format!("Could not rename: {error}"), true, cx),
            }
        });
    }

    fn save_open_under(&mut self, path: &Path, cx: &mut Context<Self>) {
        for buffer in self.project.read(cx).dirty_buffers(cx) {
            if buffer.read(cx).path.as_ref().is_some_and(|p| p.starts_with(path)) {
                let _ = buffer.update(cx, |b, cx| b.save(cx));
            }
        }
    }

    fn close_under(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        for pane in (0..self.panes.len()).rev() {
            for at in (0..self.panes[pane].tabs.len()).rev() {
                if self.panes.get(pane).and_then(|p| p.tabs.get(at)).is_some_and(|t| t.path(cx).starts_with(path)) {
                    self.close_tab(pane, at, window, cx);
                }
            }
        }
    }

    pub fn trash_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
        let text = format!("Move {name} to the Trash?");
        self.confirm("Move to Trash", &text, "Move to Trash", window, cx, move |this, window, cx| {
            this.save_open_under(&path, cx);
            this.close_under(&path, window, cx);
            match move_to_trash(&path) {
                Ok(()) => this.project.update(cx, |_, cx| cx.emit(ProjectEvent::Files)),
                Err(error) => this.show_toast(format!("Could not move to the Trash: {error}"), true, cx),
            }
        });
    }

    pub fn split_right(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.active_path(cx) else { return };
        let at = self.active_editor().map(|e| e.read(cx).position(cx));
        if self.panes.len() < 3 {
            self.panes.insert(self.pane + 1, Pane::default());
        }
        self.pane = (self.pane + 1).min(self.panes.len() - 1);
        self.open_path(&path, at, false, window, cx);
    }

    pub fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = if Theme::of(cx).dark { "light" } else { "dark" };
        Settings::change(cx, |s| s.theme = next.into());
        cx.set_global(Theme::pick(next, window.appearance()));
        cx.refresh_windows();
    }

    pub fn resize_text(&mut self, by: f32, cx: &mut Context<Self>) {
        Settings::change(cx, |s| s.font_size = (s.font_size + by).clamp(9., 28.));
        cx.refresh_windows();
    }

    pub fn history(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.travel(back, window, cx);
    }
}

/// Moves a file to the system's Trash, never deleting it. Names that are taken get a number.
fn move_to_trash(path: &Path) -> std::io::Result<()> {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let trash = if cfg!(target_os = "macos") { home.join(".Trash") } else { home.join(".local/share/Trash/files") };
    std::fs::create_dir_all(&trash)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
    let target = (0..).map(|n| trash.join(if n == 0 { name.clone() } else { format!("{name} {n}") })).find(|p| !p.exists()).unwrap();
    // A volume of its own cannot be renamed across; say so rather than delete.
    std::fs::rename(path, target)
}
