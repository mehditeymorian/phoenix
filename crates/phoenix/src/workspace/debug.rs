//! Debugging and profiling commands.
use super::navigate::{glyph, item};
use super::*;
use crate::debug_panel::{BreakpointEdit, Done};
use crate::picker::{Item, fixed};
use crate::profile_view::ProfileView;
use crate::theme::Theme;
use phoenix_core::dap::Breakpoint;
use phoenix_core::profile::{self, Profile};
use phoenix_core::run::{self, Config};
use std::collections::BTreeMap;

impl Workspace {
    /// Writes values beside the lines that use them, from the start of the function to where it stopped.
    pub fn show_values(&mut self, values: Vec<(String, String, bool)>, cx: &mut Context<Self>) {
        let at = self.project.read(cx).debug.as_ref().filter(|d| d.paused.is_some()).and_then(|d| d.frames.get(d.frame)).and_then(|f| Some((f.path.clone()?, f.line)));
        let theme = Theme::of(cx).clone();
        for editor in self.editors() {
            editor.update(cx, |e, cx| {
                let buffer = e.buffer.read(cx);
                let here = at.as_ref().filter(|(path, _)| buffer.path.as_ref() == Some(path)).map(|a| a.1);
                let mut notes: BTreeMap<u32, Vec<(String, Hsla)>> = BTreeMap::new();
                if let Some(line) = here.filter(|_| !values.is_empty()) {
                    let start = buffer.enclosing_symbols(line).last().map_or(line.saturating_sub(40), |s| s.line);
                    for l in start..=line.min(buffer.line_count() as u32 - 1) {
                        let text = buffer.line(l as usize);
                        let mut words = text.split(|c: char| !(c.is_alphanumeric() || c == '_')).collect::<Vec<_>>();
                        words.dedup();
                        let found = values.iter().filter(|(name, ..)| words.contains(&name.as_str())).take(3);
                        let list: Vec<_> = found.map(|(name, value, changed)| (format!("{name} = {value}"), if *changed { theme.warning } else { theme.faint })).collect();
                        if !list.is_empty() {
                            notes.insert(l, list);
                        }
                    }
                }
                if e.notes != notes && (here.is_some() || e.paused_line.is_some() || values.is_empty()) {
                    e.notes = notes;
                    cx.notify();
                }
            });
        }
    }

    /// Remembers the profile on show and writes what each line cost beside it.
    pub fn show_costs(&mut self, costs: Option<(Rc<Profile>, usize)>, cx: &mut Context<Self>) {
        self.costs = costs;
        for editor in self.editors() {
            self.mark_costs(&editor, cx);
        }
    }

    pub(super) fn mark_costs(&self, editor: &Entity<Editor>, cx: &mut Context<Self>) {
        let theme = Theme::of(cx).clone();
        let costs = self.costs.clone();
        editor.update(cx, |e, cx| {
            let Some(path) = e.buffer.read(cx).path.clone() else { return };
            let mut notes = BTreeMap::new();
            if let Some((profile, measure)) = costs {
                let name = path.to_string_lossy().to_string();
                let lines = profile.lines(measure, |f| f == name);
                let total = profile.total(measure).max(1);
                let unit = &profile.measures[measure].unit;
                for (line, value) in lines {
                    let share = value as f64 / total as f64;
                    // Only lines worth a look; the rest would be noise.
                    if share > 0.005 {
                        let color = if share > 0.25 { theme.error } else if share > 0.08 { theme.warning } else { theme.faint };
                        notes.insert(line - 1, vec![(format!("{}  {:.0}%", profile::show(value, unit), share * 100.), color)]);
                    }
                }
            }
            e.notes = notes;
            cx.notify();
        });
    }

    pub fn edit_breakpoint(&mut self, path: PathBuf, line: u32, breakpoint: Breakpoint, window: &mut Window, cx: &mut Context<Self>) {
        let project = self.project.clone();
        let view = cx.new(|cx| BreakpointEdit::new(project, path, line, breakpoint, window, cx));
        let subscription = cx.subscribe_in(&view, window, |this, _, _: &Done, window, cx| this.dismiss(window, cx));
        let focus = view.read(cx).focus.clone();
        self.set_overlay(Overlay::Breakpoint(view), focus, vec![subscription], window, cx);
    }

    pub(super) fn breakpoint_menu(&mut self, path: PathBuf, line: u32, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let there = self.project.read(cx).breakpoints_in(&path).get(&line).cloned();
        let paused = self.project.read(cx).debug.as_ref().is_some_and(|d| d.paused.is_some());
        let mut items = Vec::new();
        let (edit, now) = (path.clone(), there.clone().unwrap_or_default());
        items.push(MenuItem::new(if there.is_some() { "Condition, hits, message…" } else { "Breakpoint with a condition…" }, move |w, window, cx| w.edit_breakpoint(edit.clone(), line, now.clone(), window, cx)));
        if let Some(b) = there {
            let (toggle, drop) = (path.clone(), path.clone());
            let on = b.on;
            items.push(MenuItem::new(if on { "Turn off" } else { "Turn on" }, move |w, _, cx| w.project.update(cx, |p, cx| p.put_breakpoint(&toggle, line, Some(Breakpoint { on: !on, ..b.clone() }), cx))));
            items.push(MenuItem::new("Remove", move |w, _, cx| w.project.update(cx, |p, cx| p.put_breakpoint(&drop, line, None, cx))));
        }
        if paused {
            items.push(MenuItem::separator());
            items.push(MenuItem::new("Run to here", move |w, _, cx| w.project.update(cx, |p, cx| p.run_to(&path, line, cx))));
        }
        self.show_menu(at, items, window, cx);
    }

    pub fn run_to_cursor(&mut self, cx: &mut Context<Self>) {
        let (Some(editor), Some(path)) = (self.active_editor(), self.active_path(cx)) else { return };
        let line = editor.read(cx).position(cx).line;
        if self.project.read(cx).debug.as_ref().is_some_and(|d| d.paused.is_some()) {
            self.project.update(cx, |p, cx| p.run_to(&path, line, cx));
        }
    }

    /// Opens the field for expressions, with the selection already in it.
    pub fn evaluate_expression(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.active_editor().map(|e| e.read(cx).selected_text(cx)).filter(|t| !t.trim().is_empty() && !t.contains('\n'));
        self.show_tool(Tool::Debug, cx);
        if let Some(text) = selected {
            return self.debug.update(cx, |d, cx| d.watch(text, cx));
        }
        let focus = self.debug.read(cx).field(cx);
        window.focus(&focus, cx);
    }

    pub fn pick_thread(&mut self, threads: Vec<(i64, String)>, project: Entity<Project>, window: &mut Window, cx: &mut Context<Self>) {
        let items: Vec<Item> = threads.into_iter().map(|(id, name)| {
            let project = project.clone();
            Item { mono: true, ..item(glyph("structure"), name, "", move |_, cx| project.update(cx, |p, cx| p.select_thread(id, cx))) }
        }).collect();
        self.pick("Threads", "Filter by name or function", vec![], 0, "", 720., fixed(items), window, cx);
    }

    /// Lists the user's own processes to join one with the debugger.
    pub fn attach_to_process(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let packs: Vec<(String, String)> = self.project.read(cx).packs.installed().iter().filter(|m| m.debugger.as_ref().is_some_and(|d| d.attach.is_some())).map(|m| (m.id.clone(), m.name.clone())).collect();
        if packs.is_empty() {
            return self.show_toast("None of the installed languages can join a running program".into(), false, cx);
        }
        let output = std::process::Command::new("ps").args(["-xo", "pid=,comm=,args="]).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        let own = std::process::id();
        let mut items = Vec::new();
        for line in output.lines().rev() {
            let mut parts = line.split_whitespace();
            let (Some(pid), Some(name)) = (parts.next().and_then(|p| p.parse::<u32>().ok()), parts.next()) else { continue };
            if pid == own || name == "ps" {
                continue;
            }
            let args = parts.collect::<Vec<_>>().join(" ");
            let short = name.rsplit('/').next().unwrap_or(name).to_string();
            let packs = packs.clone();
            let base = item(glyph("play"), short.clone(), args.chars().take(140).collect::<String>(), Self::later(cx, move |w, window, cx| {
                // Python programs say so; everything else is a compiled one.
                let guess = if short.starts_with("python") { "python" } else { "go" };
                match packs.iter().find(|p| p.0 == guess).or(packs.first().filter(|_| packs.len() == 1)) {
                    Some(pack) => w.join_process(&pack.0, pid, &short, cx),
                    None => {
                        let items = packs.iter().map(|(id, name)| { let (id, short) = (id.clone(), short.clone()); item(glyph("bug"), name.clone(), "", Self::later(cx, move |w, _, cx| w.join_process(&id, pid, &short, cx))) }).collect();
                        w.pick("Which language is it?", "", vec![], 0, "", 420., fixed(items), window, cx);
                    }
                }
            }));
            items.push(Item { right: pid.to_string(), ..base });
        }
        self.pick("Join a running program", "Filter", vec![], 0, "", 760., fixed(items), window, cx);
    }

    fn join_process(&mut self, pack: &str, pid: u32, name: &str, cx: &mut Context<Self>) {
        self.show_tool(Tool::Debug, cx);
        let (pack, name) = (pack.to_string(), name.to_string());
        self.project.update(cx, |p, cx| p.attach(&pack, pid, name, cx));
    }

    // ---------------------------------------------------------------- profiling

    /// A fresh folder for what one run leaves behind.
    fn run_folder(kind: &str) -> std::io::Result<PathBuf> {
        let folder = phoenix_core::paths::cache_dir().join("runs").join(kind);
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder)?;
        Ok(folder)
    }

    pub fn can_profile(&self, config: &Config, cx: &App) -> bool {
        self.project.read(cx).packs.manifest(&config.pack).is_some_and(|m| m.profile.contains_key(&config.kind))
    }

    pub fn profile_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.project.read(cx).run.clone() {
            Some(config) => self.profile_config(config, window, cx),
            None => self.choose_run(window, cx),
        }
    }

    pub fn profile_config(&mut self, config: Config, window: &mut Window, cx: &mut Context<Self>) {
        let Some(manifest) = self.project.read(cx).packs.manifest(&config.pack) else { return };
        let Ok(out) = Self::run_folder("profile") else { return };
        let Some(command) = run::profile_command(&manifest, &config, &out) else {
            return self.show_toast(format!("{} cannot be profiled yet. Open Profile reads a file made elsewhere.", config.name), false, cx);
        };
        let shown = config.name.clone();
        let run = Config { name: format!("Profile {}", config.name), command, ..config };
        self.run_and_then(run, window, cx, move |w, _, window, cx| {
            let out = out.clone();
            w.read_profile(shown.clone(), move || profile::collect(&out), window, cx)
        });
    }

    /// Runs a command in the Run window and does something once it has ended, however it ended.
    pub(super) fn run_and_then(&mut self, config: Config, window: &mut Window, cx: &mut Context<Self>, then: impl Fn(&mut Self, bool, &mut Window, &mut Context<Self>) + 'static) {
        let project = self.project.read(cx);
        let (chosen, runs) = (project.run.clone(), project.runs.clone());
        self.run_config(config, false, window, cx);
        // This is not what Run should repeat next time.
        self.project.update(cx, |p, _| (p.run, p.runs) = (chosen, runs));
        let Some(terminal) = self.runs.get(self.run).cloned() else { return };
        cx.subscribe_in(&terminal, window, move |w, terminal, event, window, cx| {
            if matches!(event, TerminalEvent::Exited) {
                let ok = terminal.read(cx).exited == Some(0);
                then(w, ok, window, cx);
            }
        })
        .detach();
    }

    fn read_profile(&mut self, name: String, read: impl FnOnce() -> anyhow::Result<Vec<(String, Profile)>> + Send + 'static, window: &mut Window, cx: &mut Context<Self>) {
        let going = self.begin(&format!("Reading the profile of {name}"), cx);
        let work = cx.background_executor().spawn(async move {
            let _going = going;
            read()
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Err(error) => this.show_toast(format!("No profile: {error:#}"), true, cx),
                Ok(sets) => {
                    let weak = cx.entity().downgrade();
                    let view = cx.new(|cx| ProfileView::new(sets, weak, window, cx));
                    let focus = view.read(cx).focus.clone();
                    this.close_view("profile", window, cx);
                    this.open_view(ViewTab { key: "profile".into(), title: format!("Profile of {name}").into(), icon: "gauge", path: None, view: view.into(), focus }, window, cx);
                }
            });
        })
        .detach();
    }

    /// Reads a profile from a file, or from a running service that offers one.
    pub fn open_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = vec![
            item(glyph("file"), "From a file…", "pprof, .cpuprofile, folded stacks, or a macOS sample report", Self::later(cx, |_, window, cx| {
                let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Open".into()) });
                cx.spawn_in(window, async move |this, cx| {
                    let Ok(Ok(Some(paths))) = paths.await else { return };
                    let path = paths[0].clone();
                    let _ = this.update_in(cx, |w, window, cx| w.profile_file(path, window, cx));
                })
                .detach();
            })),
            item(glyph("pull"), "From an address…", "such as http://localhost:6060/debug/pprof/profile?seconds=10", Self::later(cx, |w, window, cx| {
                w.prompt("Address of the profile", "http://localhost:6060/debug/pprof/profile?seconds=10", "Fetch", window, cx, |w, address, window, cx| {
                    w.show_toast("Fetching. The service measures itself first, so this can take a while.".into(), false, cx);
                    let shown = address.split("//").last().unwrap_or(&address).split('/').next().unwrap_or("service").to_string();
                    w.read_profile(shown, move || {
                        anyhow::ensure!(address.starts_with("http://") || address.starts_with("https://"), "the address must start with http");
                        let output = std::process::Command::new("curl").args(["-sSf", "--max-time", "300", "--", &address]).output()?;
                        anyhow::ensure!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr).trim());
                        Ok(vec![("Profile".into(), profile::parse(&output.stdout)?)])
                    }, window, cx);
                })
            })),
        ];
        self.pick("Open a profile", "", vec![], 0, "", 640., fixed(items), window, cx);
    }

    pub fn profile_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
        self.read_profile(name, move || Ok(vec![("Profile".into(), profile::parse(&std::fs::read(&path)?)?)]), window, cx);
    }

    /// Finds a function by the name a profile gives it, for frames without a file.
    pub fn go_to_named(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let short = name.rsplit(['.', ':', '/']).next().unwrap_or(name).split('(').next().unwrap_or(name).to_string();
        let hit = self.project.read(cx).index.as_ref().and_then(|i| Some((i.root.clone(), i.declarations(&short).into_iter().next()?)));
        match hit {
            Some((root, hit)) => self.open_path(&root.join(&hit.path), Some(Position { line: hit.line, column: hit.column }), false, window, cx),
            None => self.show_toast(format!("{name} is not in this project"), false, cx),
        }
    }

    // ---------------------------------------------------------------- coverage

    pub fn run_coverage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let project = self.project.read(cx);
        let Some(root) = project.root.clone() else { return };
        // The language of the open file decides, then the first one that can.
        let open = self.active_editor().and_then(|e| e.read(cx).buffer.read(cx).manifest.clone());
        let Some(manifest) = open.into_iter().chain(project.packs.installed()).find(|m| m.coverage.is_some()) else {
            return self.show_toast("None of the installed languages can measure coverage yet".into(), false, cx);
        };
        let Ok(out) = Self::run_folder("coverage") else { return };
        let Some(command) = run::coverage_command(&manifest, &root, &out) else { return };
        let config = Config { name: "Coverage".into(), kind: "task".into(), command, cwd: root, pack: manifest.id.clone(), file: None, symbol: String::new() };
        self.run_and_then(config, window, cx, move |w, _, _, cx| {
            let found = run::read_coverage(&out);
            if found.is_empty() {
                return w.show_toast("The tests left no coverage".into(), true, cx);
            }
            let (ran, all) = found.values().flat_map(|l| l.values()).fold((0, 0), |(r, a), c| (r + (*c > 0) as usize, a + 1));
            w.show_toast(format!("Tests run {:.0}% of the lines that can run", ran as f64 / all.max(1) as f64 * 100.), false, cx);
            w.covered = found;
            for editor in w.editors() {
                w.mark_coverage(&editor, cx);
            }
        });
    }

    pub(super) fn mark_coverage(&self, editor: &Entity<Editor>, cx: &mut Context<Self>) {
        let Some(path) = editor.read(cx).buffer.read(cx).path.clone() else { return };
        let relative = self.project.read(cx).relative(&path);
        // Reports name files by module or by path; the end always agrees.
        let lines = self.covered.iter().find(|(name, _)| **name == relative || name.ends_with(&format!("/{relative}")) || Path::new(name) == path).map(|c| c.1.clone()).unwrap_or_default();
        editor.update(cx, |e, cx| {
            e.coverage = lines;
            cx.notify();
        });
    }

    pub fn clear_marks(&mut self, cx: &mut Context<Self>) {
        self.covered.clear();
        self.show_costs(None, cx);
        for editor in self.editors() {
            self.mark_coverage(&editor, cx);
        }
    }
}
