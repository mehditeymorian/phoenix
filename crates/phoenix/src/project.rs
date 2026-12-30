//! The open project: its files, index, language servers, git state, breakpoints and run configurations.
//! Panels read it and subscribe to `ProjectEvent`; none of them talk to the engine on their own.
use crate::buffer::{Buffer, BufferEvent};
use crate::settings::Settings;
use crate::ui::ask;
use gpui::*;
use phoenix_core::check;
use phoenix_core::dap::{self, Breakpoint, Breakpoints, Frame};
use phoenix_core::git::{Repo, Status as GitStatus};
use phoenix_core::undo::Risk;
use phoenix_core::vcs::Outcome;
use phoenix_core::index::{self, Ignored, Index};
use phoenix_core::lsp::{self, Diagnostic, Document, Location, Position, Server, Servers, Severity, WorkspaceEdit};
use phoenix_core::pack::Registry;
use phoenix_core::progress::{Progress, Told};
use phoenix_core::run::{self, Config};
use parking_lot_shim::Shared;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// State the MCP server reads from other threads.
mod parking_lot_shim {
    use std::sync::{Arc, Mutex};
    #[derive(Clone, Default)]
    pub struct Shared(pub Arc<Mutex<Inner>>);
    #[derive(Default)]
    pub struct Inner {
        pub unsaved: std::collections::HashMap<String, String>,
        pub problems: Vec<(String, String)>,
        pub focus: Option<String>,
    }
}

/// Work that ends sooner is not shown, so the status bar does not flicker.
const UNSEEN: Duration = Duration::from_millis(250);

/// Who reports what language servers say.
const SERVER: &str = "";

pub enum ProjectEvent {
    Files,
    Git,
    /// A git command stopped because the two sides collide.
    Conflicts,
    Problems,
    Servers,
    Runs,
    Debug,
    /// Text from the debugged program.
    DebugOutput(String),
    Error(String),
    /// Something was asked for that needs a program which is not installed.
    Needs(phoenix_core::pack::Tool),
    Notice(String),
    /// Git did something that can be undone.
    Did(String),
    /// The debugger stopped here.
    Paused(PathBuf, u32),
    Saved(PathBuf),
}

pub struct DebugState {
    pub session: Arc<dap::Session>,
    pub name: String,
    pub thread: i64,
    /// None while running.
    pub paused: Option<String>,
    pub frames: Vec<Frame>,
    pub frame: usize,
}

pub struct Project {
    /// Open windows over this project, and the one used last.
    pub windows: usize,
    pub front: Option<EntityId>,
    pub root: Option<PathBuf>,
    pub packs: Arc<Registry>,
    pub index: Option<Arc<Index>>,
    pub servers: Arc<Servers>,
    pub repo: Option<Repo>,
    pub git: GitStatus,
    /// Changes, by content, that the user keeps out of the next commit.
    pub left_out: HashMap<String, std::collections::HashSet<u64>>,
    ignored: Option<Arc<Ignored>>,
    buffers: HashMap<PathBuf, WeakEntity<Buffer>>,
    /// What is wrong in each file, put together from `reports`.
    pub diagnostics: BTreeMap<PathBuf, Vec<Diagnostic>>,
    /// The same by who said it: a language server, a plugin, or the syntax check.
    reports: HashMap<PathBuf, BTreeMap<String, Vec<Diagnostic>>>,
    /// Files looked at by the last check of the whole project, and whether one is running.
    pub checked: Option<usize>,
    pub checking: bool,
    /// Languages the app carries that this project uses and nobody added, the most used first.
    pub lacking: Vec<(Arc<phoenix_core::pack::Manifest>, PathBuf)>,
    pub breakpoints: Breakpoints,
    /// Lines worth finding again, zero-based.
    pub bookmarks: BTreeMap<PathBuf, std::collections::BTreeSet<u32>>,
    /// Every breakpoint is ignored for now.
    pub muted: bool,
    /// Where Run to Cursor should stop, once.
    cursor_stop: Option<(PathBuf, u32)>,
    /// Errors to stop at that the debugger offers: (id, label, on).
    pub filters: Vec<(String, String, bool)>,
    pub watches: Vec<String>,
    pub runs: Vec<Config>,
    pub run: Option<Config>,
    pub debug: Option<DebugState>,
    pub server_status: HashMap<String, lsp::Status>,
    pub indexing: Option<index::Activity>,
    /// What was asked for and still runs, with when it began.
    jobs: Vec<(Progress, Instant)>,
    /// Phoenix's own memory and each helper's, refreshed every few seconds.
    pub memory: u64,
    pub engines: Vec<(String, lsp::Status, u64)>,
    pub agent_pid: Option<u32>,
    pub plugins: Option<Entity<crate::plugins::Plugins>>,
    pub databases: Option<Entity<crate::database::Databases>>,
    shared: Shared,
    git_refresh: Task<()>,
    socket: Option<PathBuf>,
    _watcher: Option<notify::RecommendedWatcher>,
    _tasks: Vec<Task<()>>,
}

impl EventEmitter<ProjectEvent> for Project {}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedDebug {
    breakpoints: Vec<(PathBuf, BTreeMap<u32, Breakpoint>)>,
    watches: Vec<String>,
    #[serde(default)]
    bookmarks: Vec<(PathBuf, std::collections::BTreeSet<u32>)>,
}

fn lacking(files: &[String], packs: &Registry) -> Vec<(Arc<phoenix_core::pack::Manifest>, PathBuf)> {
    let missing: Vec<_> = phoenix_core::pack::catalog().into_iter().filter(|(m, _)| !packs.is_installed(&m.id)).collect();
    if missing.is_empty() {
        return missing;
    }
    let mut counts = vec![0usize; missing.len()];
    for file in files.iter().filter(|f| !f.starts_with("vendor/") && !f.contains("node_modules/")) {
        let path = Path::new(file);
        if packs.for_path(path).is_none() && let Some(found) = phoenix_core::pack::find_for_path(missing.iter().map(|m| &m.0), path) {
            counts[missing.iter().position(|m| m.0.id == found.id).unwrap_or(0)] += 1;
        }
    }
    let mut used: Vec<_> = missing.into_iter().zip(counts).filter(|m| m.1 > 0).collect();
    used.sort_by_key(|m| std::cmp::Reverse(m.1));
    used.into_iter().map(|m| m.0).collect()
}

fn debug_file(root: &Path) -> PathBuf {
    phoenix_core::paths::project_cache(root).join("debug.json")
}

struct AppHost {
    index: Arc<Index>,
    servers: Arc<Servers>,
    shared: Shared,
}

impl phoenix_core::mcp::Host for AppHost {
    fn index(&self) -> &Arc<Index> {
        &self.index
    }
    fn unsaved(&self) -> HashMap<String, String> {
        self.shared.0.lock().unwrap().unsaved.clone()
    }
    fn problems(&self, path: Option<&str>) -> Option<Vec<String>> {
        let shared = self.shared.0.lock().unwrap();
        Some(shared.problems.iter().filter(|(p, _)| path.is_none_or(|want| want == p)).map(|(_, text)| text.clone()).collect())
    }
    fn usages(&self, path: &str, line: u32, symbol: &str) -> Option<anyhow::Result<Vec<(String, u32, String)>>> {
        let full = self.index.root.join(path);
        let find = || -> anyhow::Result<Vec<(String, u32, String)>> {
            let text = match self.unsaved().get(path) {
                Some(text) => text.clone(),
                None => std::fs::read_to_string(&full)?,
            };
            let column = text.lines().nth(line as usize).and_then(|l| l.find(symbol)).ok_or_else(|| anyhow::anyhow!("{symbol} is not on that line"))?;
            let server = self.servers.server(&full)?;
            let (sender, receiver) = std::sync::mpsc::channel();
            let document = Document { path: full.clone(), version: -1, text: text.into() };
            server.locate("textDocument/references", self.servers.language_id(&full), document, Position { line, column: column as u32 }, move |r| {
                let _ = sender.send(r);
            });
            let locations = receiver.recv_timeout(Duration::from_secs(60))??;
            Ok(locations
                .into_iter()
                .filter_map(|l| {
                    let relative = l.path.strip_prefix(&self.index.root).ok()?.to_string_lossy().to_string();
                    let text = std::fs::read_to_string(&l.path).ok()?;
                    Some((relative, l.start.line, text.lines().nth(l.start.line as usize)?.to_string()))
                })
                .collect())
        };
        Some(find())
    }
    fn focus(&self) -> Option<String> {
        self.shared.0.lock().unwrap().focus.clone()
    }
}

impl Project {
    /// `root` is None for quick look: single files, no index and no servers unless asked.
    pub fn new(root: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let packs = Registry::open();
        let root = root.map(|r| r.canonicalize().unwrap_or(r));
        let (sender, mut events) = futures::channel::mpsc::unbounded::<lsp::Event>();
        let servers = Servers::new(root.as_deref().unwrap_or(Path::new("/")), packs.clone(), move |event| {
            let _ = sender.unbounded_send(event);
        });
        *servers.idle_after.lock() = Duration::from_secs(Settings::of(cx).idle_minutes.max(1) * 60);
        let mut tasks = vec![cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while let Some(event) = events.next().await {
                if this.update(cx, |this: &mut Self, cx| this.on_server_event(event, cx)).is_err() {
                    break;
                }
            }
        })];
        tasks.push(cx.spawn(async move |this, cx| {
            loop {
                let Ok(servers) = this.update(cx, |this: &mut Self, _| this.servers.clone()) else { break };
                let (memory, engines) = cx
                    .background_executor()
                    .spawn(async move {
                        servers.sleep_idle();
                        (phoenix_core::usage::own_memory(), servers.overview())
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    let agent = this.agent_pid.and_then(phoenix_core::usage::memory);
                    let mut engines = engines;
                    if let Some(bytes) = agent {
                        engines.push(("Agent".into(), lsp::Status::Ready, bytes));
                    }
                    if let Some(plugins) = this.plugins.clone() {
                        engines.extend(plugins.read(cx).processes().into_iter().map(|(name, pid)| (name, lsp::Status::Ready, phoenix_core::usage::memory(pid).unwrap_or(0))));
                    }
                    if let Some(debug) = &this.debug {
                        engines.push(("Debugger".into(), lsp::Status::Ready, phoenix_core::usage::memory(debug.session.pid).unwrap_or(0)));
                    }
                    let shown = |bytes: u64| bytes >> 20;
                    if shown(this.memory) != shown(memory) || this.engines != engines {
                        (this.memory, this.engines) = (memory, engines);
                        cx.notify();
                    }
                });
                cx.background_executor().timer(Duration::from_secs(4)).await;
            }
        }));
        let mut project = Self {
            windows: 0,
            front: None,
            packs: packs.clone(),
            index: None,
            servers,
            repo: None,
            git: GitStatus::default(),
            left_out: HashMap::new(),
            ignored: None,
            buffers: HashMap::new(),
            diagnostics: BTreeMap::new(),
            reports: HashMap::new(),
            checked: None,
            checking: false,
            lacking: Vec::new(),
            breakpoints: Breakpoints::new(),
            bookmarks: BTreeMap::new(),
            muted: false,
            cursor_stop: None,
            filters: Vec::new(),
            watches: Vec::new(),
            runs: Vec::new(),
            run: None,
            debug: None,
            server_status: HashMap::new(),
            indexing: None,
            jobs: Vec::new(),
            memory: 0,
            engines: Vec::new(),
            agent_pid: None,
            plugins: None,
            databases: None,
            shared: Shared::default(),
            git_refresh: Task::ready(()),
            socket: None,
            _watcher: None,
            _tasks: tasks,
            root: root.clone(),
        };
        if let Some(root) = root {
            crate::settings::remember_project(&root);
            project.ignored = Some(Arc::new(Ignored::new(&root)));
            if let Some(saved) = std::fs::read_to_string(debug_file(&root)).ok().and_then(|t| serde_json::from_str::<SavedDebug>(&t).ok()) {
                project.breakpoints = saved.breakpoints.into_iter().filter(|b| b.0.exists()).collect();
                project.bookmarks = saved.bookmarks.into_iter().filter(|b| b.0.exists()).collect();
                project.watches = saved.watches;
            }
            project.open_index(root, cx);
        }
        project
    }

    fn open_index(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        let index = Index::open(&root, self.packs.clone());
        self.index = Some(index.clone());
        let host = Arc::new(AppHost { index: index.clone(), servers: self.servers.clone(), shared: self.shared.clone() });
        self.socket = phoenix_core::mcp::listen(&index.root, host).map_err(|e| log::warn!("mcp: {e:#}")).ok();
        // File changes, batched by the engine.
        let (sender, mut changes) = futures::channel::mpsc::unbounded::<Vec<PathBuf>>();
        self._watcher = index::watch(&index.root, move |paths| {
            let _ = sender.unbounded_send(paths);
        })
        .map_err(|e| log::warn!("watching files: {e:#}"))
        .ok();
        let watched = index.clone();
        self._tasks.push(cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while let Some(paths) = changes.next().await {
                let ignored = this.update(cx, |this: &mut Self, _| this.ignored.clone()).ok().flatten();
                let index = watched.clone();
                let (relevant, many) = cx
                    .background_executor()
                    .spawn(async move {
                        let files: Vec<PathBuf> =
                            paths.into_iter().filter(|p| ignored.as_ref().is_none_or(|i| !i.matches(p, p.is_dir()))).collect();
                        // New folders arrive as one event; compare everything then.
                        let many = files.iter().any(|p| p.is_dir()) || files.len() > 300;
                        if !many && let Err(error) = index.update(&files) {
                            log::warn!("index: {error:#}");
                        }
                        (files, many)
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    for path in &relevant {
                        if let Some(buffer) = this.buffers.get(path).and_then(|b| b.upgrade()) {
                            buffer.update(cx, |b, cx| b.check_disk(cx));
                        }
                    }
                    this.refresh_git(cx);
                    if many {
                        this.catch_up("at once", cx);
                    } else {
                        this.check_files(relevant, false, cx).detach();
                    }
                    cx.emit(ProjectEvent::Files);
                });
            }
        }));
        let repo_root = root;
        self._tasks.push(cx.spawn(async move |this, cx| {
            let repo = cx.background_executor().spawn(async move { Repo::find(&repo_root) }).await;
            let _ = this.update(cx, |this, cx| {
                this.repo = repo;
                this.refresh_git(cx);
            });
        }));
        self.catch_up("since last time", cx);
    }

    /// Brings the index up to date in the background, reporting progress.
    pub fn catch_up(&mut self, when: &'static str, cx: &mut Context<Self>) {
        let Some(index) = self.index.clone() else { return };
        let packs = self.packs.clone();
        let progress = index.clone();
        let tidy = index.root.clone();
        cx.background_executor().spawn(async move { phoenix_core::history::tidy(&tidy) }).detach();
        self._tasks.push(cx.spawn(async move |this, cx| {
            let work = cx.background_executor().spawn(async move {
                index::background_priority();
                let result = index.refresh(when);
                let runs = run::discover(&index, &packs);
                let lacking = lacking(&index.files(), &packs);
                index::release_memory();
                (result, runs, lacking)
            });
            let ticker = this.update(cx, |_, cx| {
                cx.spawn(async move |this: WeakEntity<Self>, cx| {
                    loop {
                        cx.background_executor().timer(Duration::from_millis(120)).await;
                        let now = progress.activity().filter(|a| a.total > 200);
                        let _ = this.update(cx, |this, cx| {
                            if this.indexing != now {
                                this.indexing = now;
                                cx.notify();
                            }
                        });
                    }
                })
            });
            let (result, runs, lacking) = work.await;
            drop(ticker);
            let _ = this.update(cx, |this, cx| {
                this.indexing = this.index.as_ref().and_then(|i| i.activity()).filter(|a| a.paused);
                if let Err(error) = result {
                    cx.emit(ProjectEvent::Error(format!("Indexing failed: {error:#}")));
                }
                if this.run.is_none() {
                    this.run = runs.first().cloned();
                }
                this.runs = runs;
                this.lacking = lacking;
                cx.emit(ProjectEvent::Files);
                cx.emit(ProjectEvent::Runs);
                cx.notify();
            });
        }));
    }

    // ---------------------------------------------------------------- work in the background

    /// Shows in the status bar that something is going on, for as long as the work holds what this gives. Without a
    /// title, the git commands that run give it one.
    pub fn begin(&mut self, title: &str, cx: &mut Context<Self>) -> Progress {
        let progress = Progress::new(title);
        self.jobs.push((progress.clone(), Instant::now()));
        if self.jobs.len() > 1 {
            // Already being watched.
            return progress;
        }
        cx.spawn(async move |this, cx| {
            let mut shown = Vec::new();
            loop {
                cx.background_executor().timer(Duration::from_millis(80)).await;
                let more = this.update(cx, |this, cx| {
                    // What was quick never shows, and what shows stays long enough to be seen.
                    this.jobs.retain(|(p, since)| !p.is_over() || (UNSEEN..UNSEEN + Duration::from_millis(500)).contains(&since.elapsed()));
                    let now = this.jobs();
                    if now != shown {
                        shown = now;
                        cx.notify();
                    }
                    !this.jobs.is_empty()
                });
                if !more.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
        progress
    }

    /// What has been going on for long enough to be worth showing, the latest first.
    pub fn jobs(&self) -> Vec<Told> {
        let seen = self.jobs.iter().rev().filter(|j| j.1.elapsed() >= UNSEEN);
        seen.map(|(progress, _)| {
            let mut told = progress.told();
            if progress.is_over() {
                told.share = told.share.map(|_| 1.);
            }
            if told.title.is_empty() {
                told.title = "Git".into();
            }
            told
        })
        .collect()
    }

    /// Stops indexing until asked to go on. What is done so far stays usable.
    pub fn pause_indexing(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.index.clone() else { return };
        if index.is_paused() {
            index.resume();
            self.catch_up("while indexing was paused", cx);
        } else {
            index.pause();
        }
        self.indexing = index.activity();
        cx.notify();
    }

    pub fn rebuild_index(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.index.clone() else { return };
        cx.spawn(async move |this, cx| {
            cx.background_executor().spawn(async move { (index.resume(), index.forget()) }).await;
            let _ = this.update(cx, |this, cx| this.catch_up("since", cx));
        })
        .detach();
    }

    /// After packs were installed or removed.
    pub fn packs_changed(&mut self, cx: &mut Context<Self>) {
        self.servers.retry();
        let open: Vec<_> = self.buffers.values().filter_map(|b| b.upgrade()).collect();
        for buffer in open {
            buffer.update(cx, |b, cx| b.follow_packs(&self.packs, cx));
        }
        self.catch_up("at once", cx);
        cx.emit(ProjectEvent::Files);
        cx.notify();
    }

    pub fn close(&mut self) {
        self.servers.stop_all();
        if let Some(index) = &self.index {
            index.stop();
        }
        if let Some(debug) = self.debug.take() {
            debug.session.stop();
        }
        if let Some(socket) = self.socket.take() {
            let _ = std::fs::remove_file(socket);
        }
    }

    pub fn relative(&self, path: &Path) -> String {
        let root = self.root.as_deref();
        let short = root.and_then(|r| path.strip_prefix(r).ok()).unwrap_or(path);
        short.to_string_lossy().to_string()
    }

    pub fn is_ignored(&self, path: &Path, is_dir: bool) -> bool {
        self.ignored.as_ref().is_some_and(|i| i.matches(path, is_dir))
    }

    // ---------------------------------------------------------------- files

    pub fn open_buffer(&mut self, path: &Path, cx: &mut Context<Self>) -> anyhow::Result<Entity<Buffer>> {
        let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if let Some(buffer) = self.buffers.get(&path).and_then(|b| b.upgrade()) {
            return Ok(buffer);
        }
        let mut loaded = None;
        let packs = self.packs.clone();
        let buffer = cx.new(|cx| match Buffer::load(&path, &packs, cx) {
            Ok(buffer) => buffer,
            Err(error) => {
                loaded = Some(error);
                Buffer::plain("", cx)
            }
        });
        if let Some(error) = loaded {
            return Err(error);
        }
        if let Some(items) = self.diagnostics.get(&path).cloned() {
            buffer.update(cx, |b, cx| b.set_diagnostics(items, cx));
        }
        let root = self.root.clone().filter(|r| path.starts_with(r));
        buffer.update(cx, |b, _| b.history = root);
        cx.subscribe(&buffer, Self::on_buffer_event).detach();
        let closed = path.clone();
        cx.observe_release(&buffer, move |this, _, _| {
            this.buffers.remove(&closed);
            this.shared.0.lock().unwrap().unsaved.remove(&this.relative(&closed));
            if this.servers.is_running(&closed)
                && let Ok(server) = this.servers.server(&closed)
            {
                server.close(closed.clone());
            }
        })
        .detach();
        self.buffers.insert(path.clone(), buffer.downgrade());
        self.load_head(&path, cx);
        if Settings::of(cx).language_servers == "always" && self.root.is_some() {
            self.session(&buffer, true, cx);
        } else if self.servers.is_running(&path) {
            self.session(&buffer, false, cx);
        }
        Ok(buffer)
    }

    pub fn buffer(&self, path: &Path) -> Option<Entity<Buffer>> {
        self.buffers.get(path)?.upgrade()
    }

    pub fn dirty_buffers(&self, cx: &App) -> Vec<Entity<Buffer>> {
        self.buffers.values().filter_map(|b| b.upgrade()).filter(|b| b.read(cx).is_dirty()).collect()
    }

    fn load_head(&mut self, path: &Path, cx: &mut Context<Self>) {
        let (Some(repo), Some(buffer)) = (self.repo.clone(), self.buffer(path)) else { return };
        let (path, buffer) = (path.to_path_buf(), buffer.downgrade());
        cx.spawn(async move |_, cx| {
            let head = cx.background_executor().spawn(async move { repo.head_text(&path) }).await;
            let _ = buffer.update(cx, |b, cx| b.set_head(head, cx));
        })
        .detach();
    }

    fn on_buffer_event(&mut self, buffer: Entity<Buffer>, event: &BufferEvent, cx: &mut Context<Self>) {
        let Some(path) = buffer.read(cx).path.clone() else { return };
        let relative = self.relative(&path);
        match event {
            BufferEvent::Edited(_) => {
                // Breakpoints stay on their lines of code, not on their line numbers.
                let moves = buffer.update(cx, |b, _| std::mem::take(&mut b.moves));
                if !moves.is_empty() && let Some(lines) = self.bookmarks.get_mut(&path) {
                    for (after, by) in &moves {
                        *lines = lines.iter().map(|l| if l > after { (*l as i64 + by).max(*after as i64) as u32 } else { *l }).collect();
                    }
                    self.save_debug();
                }
                if !moves.is_empty() && let Some(lines) = self.breakpoints.get_mut(&path) {
                    for (after, by) in moves {
                        *lines = std::mem::take(lines).into_iter().map(|(line, b)| (if line > after { (line as i64 + by).max(after as i64) as u32 } else { line }, b)).collect();
                    }
                    self.save_debug();
                }
                let text = buffer.read(cx).is_dirty().then(|| buffer.read(cx).text().to_string());
                {
                    let mut shared = self.shared.0.lock().unwrap();
                    match text {
                        Some(text) => shared.unsaved.insert(relative, text),
                        None => shared.unsaved.remove(&relative),
                    };
                }
                // The first edit is the moment language support earns its memory.
                self.session(&buffer, true, cx);
                cx.notify();
            }
            BufferEvent::Saved => {
                cx.emit(ProjectEvent::Saved(path.clone()));
                self.shared.0.lock().unwrap().unsaved.remove(&relative);
                if self.servers.is_running(&path)
                    && let Ok(server) = self.servers.server(&path)
                {
                    server.saved(path.clone());
                }
                if let Some(index) = self.index.clone() {
                    cx.background_executor()
                        .spawn(async move {
                            let _ = index.update(&[path]);
                        })
                        .detach();
                }
                self.refresh_git(cx);
            }
            BufferEvent::Checked => {
                let items = buffer.read(cx).syntax.clone();
                self.report(path, check::SOURCE, items, cx);
            }
            BufferEvent::Refreshed => {}
        }
    }

    pub fn set_focus(&self, description: Option<String>) {
        self.shared.0.lock().unwrap().focus = description;
    }

    pub fn unsaved(&self) -> HashMap<String, String> {
        self.shared.0.lock().unwrap().unsaved.clone()
    }

    /// Saves, tidying first when the settings ask for it.
    pub fn save(&mut self, buffer: Entity<Buffer>, cx: &mut Context<Self>) -> Task<()> {
        self.save_with(buffer, true, cx)
    }

    /// `tidy` is false while the user may still be typing: code must not move under the caret.
    pub fn save_with(&mut self, buffer: Entity<Buffer>, tidy: bool, cx: &mut Context<Self>) -> Task<()> {
        let format = tidy && Settings::of(cx).format_on_save && self.server_running(&buffer, cx);
        let session = if format { self.session(&buffer, false, cx) } else { None };
        cx.spawn(async move |this, cx| {
            if let Some((server, language, document)) = session
                && server.supports("documentFormattingProvider")
            {
                let (tab, hard) = buffer.read_with(cx, |b, _| b.manifest.as_ref().map_or((4, false), |m| (m.indent, m.hard_tabs)));
                let version = document.version;
                let answer = ask(|reply| server.format(language, document, tab, hard, reply));
                let timeout = cx.background_executor().timer(Duration::from_millis(1500));
                if let futures::future::Either::Left((Ok(Ok(edits)), _)) = futures::future::select(answer, Box::pin(timeout)).await {
                    buffer.update(cx, |b, cx| {
                        if b.version == version && !edits.is_empty() {
                            let edits = edits.iter().map(|e| (b.offset(e.start)..b.offset(e.end), e.text.clone())).collect();
                            b.edit(edits, &[], false, cx);
                        }
                    });
                }
            }
            let result = buffer.update(cx, |b, cx| b.save(cx));
            if let Err(error) = result {
                let _ = this.update(cx, |_, cx| cx.emit(ProjectEvent::Error(format!("Could not save: {error:#}"))));
            }
        })
    }

    /// Writes text into a file through its buffer, so it can be undone, and saves it.
    pub fn write_file(&mut self, path: &Path, text: &str, cx: &mut Context<Self>) -> anyhow::Result<()> {
        if !path.exists() {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, text)?;
            return Ok(());
        }
        let buffer = self.open_buffer(path, cx)?;
        buffer.update(cx, |b, cx| {
            b.set_text(text, cx);
            b.save(cx)
        })
    }

    /// Applies edits across files. Open files change in their editors; the rest are written to disk.
    pub fn apply_edit(&mut self, edit: WorkspaceEdit, cx: &mut Context<Self>) -> usize {
        let mut files = 0;
        for (path, edits) in edit.files {
            if edits.is_empty() {
                continue;
            }
            let was_open = self.buffer(&path).is_some();
            match self.open_buffer(&path, cx) {
                Ok(buffer) => {
                    files += 1;
                    let result = buffer.update(cx, |b, cx| {
                        let edits = edits.iter().map(|e| (b.offset(e.start)..b.offset(e.end), e.text.clone())).collect();
                        b.edit(edits, &[], false, cx);
                        if was_open { Ok(()) } else { b.save(cx) }
                    });
                    if let Err(error) = result {
                        cx.emit(ProjectEvent::Error(format!("{}: {error:#}", self.relative(&path))));
                    }
                }
                Err(error) => cx.emit(ProjectEvent::Error(format!("{}: {error:#}", self.relative(&path)))),
            }
        }
        files
    }

    // ---------------------------------------------------------------- language servers

    pub fn server_running(&self, buffer: &Entity<Buffer>, cx: &App) -> bool {
        buffer.read(cx).path.as_ref().is_some_and(|p| self.servers.is_running(p))
    }

    /// The server for a buffer with the buffer's current text. Starts it when `start` is set and the
    /// settings allow it.
    pub fn session(&mut self, buffer: &Entity<Buffer>, start: bool, cx: &mut Context<Self>) -> Option<(Arc<Server>, String, Document)> {
        let path = buffer.read(cx).path.clone()?;
        if Settings::of(cx).language_servers == "off" || self.root.is_none() || !self.servers.has_server(&path) {
            return None;
        }
        if !start && !self.servers.is_running(&path) {
            return None;
        }
        let server = self.servers.server(&path).ok()?;
        let language = self.servers.language_id(&path);
        let document = buffer.update(cx, |b, _| b.document())?;
        server.sync(language.clone(), document.clone());
        Some((server, language, document))
    }

    fn on_server_event(&mut self, event: lsp::Event, cx: &mut Context<Self>) {
        match event {
            lsp::Event::Diagnostics { path, items } => {
                self.report(path, SERVER, items, cx);
            }
            lsp::Event::Status { server, status } => {
                if status == lsp::Status::Ready {
                    // Open files get their problems and hints without waiting for an edit.
                    let open: Vec<_> = self.buffers.values().filter_map(|b| b.upgrade()).collect();
                    for buffer in open {
                        self.session(&buffer, false, cx);
                    }
                }
                if let lsp::Status::Failed(reason) = &status {
                    cx.emit(ProjectEvent::Error(format!("{server}: {reason}")));
                }
                self.server_status.insert(server, status);
                // A server that came or went changes who speaks about syntax.
                let known: Vec<PathBuf> = self.reports.iter().filter(|(_, r)| r.contains_key(check::SOURCE)).map(|(p, _)| p.clone()).collect();
                known.into_iter().for_each(|p| self.put_together(p, cx));
                cx.emit(ProjectEvent::Servers);
            }
            lsp::Event::Apply(edit) => {
                self.apply_edit(edit, cx);
            }
        }
        cx.notify();
    }

    /// Replaces what one source says about a file. Syntax errors step back where a language server is at work,
    /// because it says the same and more.
    pub fn report(&mut self, path: PathBuf, source: &str, items: Vec<Diagnostic>, cx: &mut Context<Self>) {
        let own = self.reports.entry(path.clone()).or_default();
        if own.get(source).map_or(items.is_empty(), |old| *old == items) {
            return;
        }
        if items.is_empty() { own.remove(source) } else { own.insert(source.to_string(), items) };
        if own.is_empty() {
            self.reports.remove(&path);
        }
        self.put_together(path, cx);
        let lines = self
            .diagnostics
            .iter()
            .flat_map(|(path, items)| {
                let path = self.relative(path);
                items.iter().filter(|d| d.severity <= Severity::Warning).map(move |d| {
                    let level = if d.severity == Severity::Error { "error" } else { "warning" };
                    (path.clone(), format!("{path}:{}: {level}: {}", d.start.line + 1, d.message))
                })
            })
            .collect();
        self.shared.0.lock().unwrap().problems = lines;
        cx.emit(ProjectEvent::Problems);
        cx.notify();
    }

    fn put_together(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let served = self.servers.is_running(&path) && self.server_status.values().any(|s| *s == lsp::Status::Ready);
        let mut all: Vec<Diagnostic> = Vec::new();
        for (source, items) in self.reports.get(&path).into_iter().flatten().filter(|(source, _)| *source != check::SOURCE) {
            let _ = source;
            all.extend(items.iter().cloned());
        }
        if !served && let Some(items) = self.reports.get(&path).and_then(|r| r.get(check::SOURCE)) {
            let more: Vec<_> = items.iter().filter(|d| !all.iter().any(|a| a.start.line == d.start.line && a.severity == Severity::Error)).cloned().collect();
            all.extend(more);
        }
        if let Some(buffer) = self.buffer(&path) {
            buffer.update(cx, |b, cx| b.set_diagnostics(all.clone(), cx));
        }
        if all.is_empty() { self.diagnostics.remove(&path); } else { self.diagnostics.insert(path, all); }
    }

    /// Looks for syntax errors in files that are not open, such as those an agent has just written.
    pub fn check_files(&mut self, files: Vec<PathBuf>, everything: bool, cx: &mut Context<Self>) -> Task<()> {
        let files: Vec<PathBuf> = files.into_iter().filter(|p| self.buffer(p).is_none() && !self.is_ignored(p, false)).collect();
        if files.is_empty() && !everything {
            return Task::ready(());
        }
        self.checking |= everything;
        cx.notify();
        let packs = self.packs.clone();
        let gone: Vec<PathBuf> = files.iter().filter(|p| !p.exists()).cloned().collect();
        let work = cx.background_executor().spawn(async move { check::check_files(&packs, &files, &Default::default()) });
        cx.spawn(async move |this, cx| {
            let found = work.await;
            let _ = this.update(cx, |this, cx| {
                if everything {
                    (this.checking, this.checked) = (false, Some(found.len()));
                }
                for path in gone {
                    this.report(path, check::SOURCE, Vec::new(), cx);
                }
                for (path, items) in found {
                    if this.buffer(&path).is_none() {
                        this.report(path, check::SOURCE, items, cx);
                    }
                }
                cx.notify();
            });
        })
    }

    pub fn check_everything(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let Some(index) = self.index.clone().filter(|_| !self.checking) else { return Task::ready(()) };
        let files = index.files().into_iter().map(|f| index.root.join(f)).collect();
        self.check_files(files, true, cx)
    }

    /// Problems from a plugin replace the ones it reported for the file before.
    pub fn plugin_marks(&mut self, plugin: &str, path: &str, marks: Vec<crate::plugins::Mark>, cx: &mut Context<Self>) {
        let path = self.root.clone().unwrap_or_default().join(path);
        if let Some(buffer) = self.buffer(&path) {
            buffer.update(cx, |b, cx| {
                b.marks.insert(plugin.to_string(), marks);
                cx.notify();
            });
        }
    }

    /// After plugins came or went: what they drew goes, and files are looked at again.
    pub fn plugins_changed(&mut self, names: &[String], cx: &mut Context<Self>) {
        for buffer in self.buffers.values().filter_map(|b| b.upgrade()).collect::<Vec<_>>() {
            buffer.update(cx, |b, cx| {
                b.marks.clear();
                b.look_again(cx);
            });
        }
        let gone: Vec<PathBuf> = self.reports.iter().filter(|(_, r)| r.keys().any(|k| names.contains(k))).map(|(p, _)| p.clone()).collect();
        for path in gone {
            for name in names {
                self.report(path.clone(), name, Vec::new(), cx);
            }
        }
    }

    pub fn plugin_problems(&mut self, source: &str, path: &str, items: &[serde_json::Value], cx: &mut Context<Self>) {
        let path = self.root.clone().unwrap_or_default().join(path);
        let found = items.iter().filter_map(|item| {
            let line = (item["line"].as_u64()? as u32).saturating_sub(1);
            let severity = match item["severity"].as_str() { Some("warning") => Severity::Warning, Some("info") => Severity::Info, _ => Severity::Error };
            let column = |key: &str| item[key].as_u64().map(|c| c as u32);
            Some(Diagnostic { start: Position { line, column: column("from").unwrap_or(0) }, end: Position { line, column: column("to").unwrap_or(10_000) }, severity, message: item["message"].as_str()?.to_string(), source: source.to_string(), unused: false, raw: serde_json::Value::Null })
        });
        let found = found.collect();
        self.report(path, source, found, cx);
    }

    /// Definition, implementation or usages: from the server when it can answer, else from the index.
    pub fn locate(&mut self, method: &'static str, buffer: &Entity<Buffer>, at: usize, cx: &mut Context<Self>) -> Task<Vec<Location>> {
        let position = buffer.read(cx).position(at);
        let word = {
            let b = buffer.read(cx);
            b.text()[b.word_at(at)].to_string()
        };
        let index = self.index.clone();
        let unsaved = self.unsaved();
        let session = self.session(buffer, true, cx);
        cx.spawn(async move |_, cx| {
            if let Some((server, language, document)) = session {
                let origin = document.path.clone();
                let answer = ask(|reply| server.locate(method, language, document, position, reply));
                // Usages may take a while in a cold project; a jump should not.
                let patience = if method.ends_with("definition") { 2500 } else { 60_000 };
                let timeout = cx.background_executor().timer(Duration::from_millis(patience));
                if let futures::future::Either::Left((Ok(Ok(found)), _)) = futures::future::select(answer, Box::pin(timeout)).await {
                    let own_line = |l: &Location| l.path == origin && l.start <= position && position <= l.end;
                    if !found.is_empty() && !(method.ends_with("definition") && found.len() == 1 && own_line(&found[0]) && word.is_empty()) {
                        return found;
                    }
                }
            }
            let Some(index) = index.filter(|_| !word.is_empty()) else { return Vec::new() };
            cx.background_executor()
                .spawn(async move {
                    if method.ends_with("references") {
                        let query = index::TextQuery { pattern: word, case_sensitive: true, whole_word: true, ..Default::default() };
                        let hits = index.search(&query, &unsaved, 2000, &Default::default()).map(|r| r.0).unwrap_or_default();
                        return hits
                            .into_iter()
                            .map(|h| Location {
                                path: index.root.join(&h.path),
                                start: Position { line: h.line, column: h.range.start as u32 },
                                end: Position { line: h.line, column: h.range.end as u32 },
                            })
                            .collect();
                    }
                    index
                        .declarations(&word)
                        .into_iter()
                        .map(|h| Location {
                            path: index.root.join(&h.path),
                            start: Position { line: h.line, column: h.column },
                            end: Position { line: h.line, column: h.column + h.name.len() as u32 },
                        })
                        .collect()
                })
                .await
        })
    }

    // ---------------------------------------------------------------- git

    pub fn refresh_git(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.repo.clone() else { return };
        self.git_refresh = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(80)).await;
            let status = cx.background_executor().spawn(async move { repo.status() }).await;
            let _ = this.update(cx, |this, cx| {
                match status {
                    Ok(status) => {
                        let moved = status.branch != this.git.branch;
                        if status != this.git {
                            if this.git == GitStatus::default() && let Some(repo) = &this.repo {
                                // What is not committed yet is what somebody is working on.
                                let changed = status.changes.iter().take(300).map(|c| repo.root.join(&c.path)).filter(|p| p.is_file()).collect();
                                this.check_files(changed, false, cx).detach();
                            }
                            this.git = status;
                            cx.emit(ProjectEvent::Git);
                            cx.notify();
                        }
                        let open: Vec<PathBuf> = this.buffers.keys().cloned().collect();
                        for path in open {
                            this.load_head(&path, cx);
                        }
                        if moved {
                            cx.emit(ProjectEvent::Files);
                        }
                    }
                    Err(error) => log::warn!("git status: {error:#}"),
                }
            });
        });
    }

    /// Runs a git command off the main thread, then refreshes. Failures are shown to the user.
    pub fn git_command(&mut self, done: String, work: impl FnOnce(&Repo) -> anyhow::Result<()> + Send + 'static, cx: &mut Context<Self>) -> Task<bool> {
        let Some(repo) = self.repo.clone() else { return Task::ready(false) };
        let repo = repo.with(self.begin("", cx));
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { work(&repo) }).await;
            let ok = result.is_ok();
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => cx.emit(ProjectEvent::Notice(done)),
                    Err(error) => cx.emit(ProjectEvent::Error(format!("{error:#}"))),
                }
                this.refresh_git(cx);
            });
            ok
        })
    }

    /// A git command that may stop at conflicts, which is not a failure. It is written down, so it can be undone.
    pub fn git_operation(&mut self, done: String, risk: Risk, work: impl FnOnce(&Repo) -> anyhow::Result<Outcome> + Send + 'static, cx: &mut Context<Self>) -> Task<Option<Outcome>> {
        let Some(repo) = self.repo.clone() else { return Task::ready(None) };
        let repo = repo.with(self.begin("", cx));
        cx.spawn(async move |this, cx| {
            let label = done.clone();
            let work = async move {
                let last = |r: &Repo| r.undoable().0;
                let before = last(&repo);
                let outcome = repo.recorded(&label, risk, work)?;
                let step = last(&repo);
                // What went on from an earlier stop is named after how it began.
                anyhow::Ok((outcome, repo.status()?, step.filter(|s| before.as_ref() != Some(s)).map(|s| s.label)))
            };
            let result = cx.background_executor().spawn(work).await;
            this.update(cx, |this, cx| {
                let outcome = match result {
                    Ok((outcome, status, undoable)) => {
                        this.git = status;
                        cx.emit(ProjectEvent::Git);
                        match outcome {
                            Outcome::Done => cx.emit(undoable.map_or(ProjectEvent::Notice(done), ProjectEvent::Did)),
                            Outcome::Conflicts => cx.emit(ProjectEvent::Conflicts),
                        }
                        Some(outcome)
                    }
                    Err(error) => {
                        cx.emit(ProjectEvent::Error(format!("{error:#}")));
                        None
                    }
                };
                this.refresh_git(cx);
                cx.notify();
                outcome
            })
            .ok()
            .flatten()
        })
    }

    // ---------------------------------------------------------------- debugging

    pub fn breakpoints_in(&self, path: &Path) -> BTreeMap<u32, Breakpoint> {
        self.breakpoints.get(path).cloned().unwrap_or_default()
    }

    pub fn toggle_breakpoint(&mut self, path: &Path, line: u32, cx: &mut Context<Self>) {
        let there = self.breakpoints.get(path).is_some_and(|b| b.contains_key(&line));
        self.put_breakpoint(path, line, (!there).then(Breakpoint::default), cx);
    }

    /// Sets, changes or removes one breakpoint.
    pub fn put_breakpoint(&mut self, path: &Path, line: u32, breakpoint: Option<Breakpoint>, cx: &mut Context<Self>) {
        let lines = self.breakpoints.entry(path.to_path_buf()).or_default();
        match breakpoint {
            Some(breakpoint) => { lines.insert(line, breakpoint); }
            None => { lines.remove(&line); }
        }
        if lines.is_empty() {
            self.breakpoints.remove(path);
        }
        self.breakpoints_changed(cx);
    }

    pub fn toggle_muted(&mut self, cx: &mut Context<Self>) {
        self.muted = !self.muted;
        self.breakpoints_changed(cx);
    }

    pub fn breakpoints_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(debug) = &self.debug {
            debug.session.set_breakpoints(self.effective_breakpoints());
        }
        self.save_debug();
        cx.emit(ProjectEvent::Debug);
        cx.notify();
    }

    pub fn save_debug(&self) {
        let Some(root) = &self.root else { return };
        let saved = SavedDebug { breakpoints: self.breakpoints.clone().into_iter().collect(), watches: self.watches.clone(), bookmarks: self.bookmarks.clone().into_iter().collect() };
        let _ = std::fs::write(debug_file(root), serde_json::to_string(&saved).unwrap_or_default());
    }

    pub fn toggle_bookmark(&mut self, path: &Path, line: u32, cx: &mut Context<Self>) {
        let lines = self.bookmarks.entry(path.to_path_buf()).or_default();
        if !lines.remove(&line) {
            lines.insert(line);
        }
        if lines.is_empty() {
            self.bookmarks.remove(path);
        }
        self.save_debug();
        cx.emit(ProjectEvent::Debug);
        cx.notify();
    }

    /// The debugger looks at the program on every pass of these, which slows it down a lot.
    pub fn has_checks(&self) -> bool {
        !self.muted && self.breakpoints.values().flat_map(|l| l.values()).any(|b| b.on && !(b.condition.is_empty() && b.hits.is_empty()))
    }

    /// What the debugger is told: nothing while muted, except where the user wants to run to.
    fn effective_breakpoints(&self) -> Breakpoints {
        let mut all = if self.muted { Breakpoints::new() } else { self.breakpoints.clone() };
        if let Some((path, line)) = &self.cursor_stop {
            all.entry(path.clone()).or_default().insert(*line, Breakpoint::default());
        }
        all
    }

    pub fn run_to(&mut self, path: &Path, line: u32, cx: &mut Context<Self>) {
        self.cursor_stop = Some((path.to_path_buf(), line));
        let all = self.effective_breakpoints();
        if let Some(debug) = &self.debug {
            debug.session.set_breakpoints(all);
        }
        self.debug_step("continue", cx);
    }

    pub fn toggle_filter(&mut self, id: &str, cx: &mut Context<Self>) {
        self.filters.iter_mut().filter(|f| f.0 == id).for_each(|f| f.2 = !f.2);
        if let Some(debug) = &self.debug {
            debug.session.set_filters(self.filters.iter().filter(|f| f.2).map(|f| f.0.clone()).collect());
        }
        cx.notify();
    }

    pub fn select_thread(&mut self, thread: i64, cx: &mut Context<Self>) {
        if let Some(debug) = &self.debug {
            debug.session.stack(thread, debug.paused.clone().unwrap_or_else(|| "paused".into()));
        }
        cx.notify();
    }

    pub fn can_debug(&self, config: &Config) -> bool {
        self.packs.manifest(&config.pack).and_then(|m| m.debugger.clone()).is_some_and(|d| d.launch.contains_key(&config.kind))
    }

    pub fn start_debugging(&mut self, config: Config, cx: &mut Context<Self>) {
        self.stop_debugging(cx);
        let Some(debugger) = self.packs.manifest(&config.pack).and_then(|m| m.debugger.clone()) else { return };
        let Some(template) = debugger.launch.get(&config.kind).cloned() else {
            return cx.emit(ProjectEvent::Error(format!("{} cannot be debugged yet", config.name)));
        };
        let arguments = dap::launch_arguments(&template, &config.cwd, config.file.as_deref(), &config.symbol);
        self.debug_with(debugger, "launch", arguments, config, cx);
    }

    /// Joins a program that is already running. Stopping lets it run on.
    pub fn attach(&mut self, pack: &str, pid: u32, name: String, cx: &mut Context<Self>) {
        self.stop_debugging(cx);
        let Some(debugger) = self.packs.manifest(pack).and_then(|m| m.debugger.clone()) else { return };
        let Some(template) = &debugger.attach else { return };
        // Adapters want a number, not text.
        let mut arguments = dap::launch_arguments(template, self.root.as_deref().unwrap_or(Path::new("/")), None, "");
        for value in arguments.as_object_mut().into_iter().flat_map(|m| m.values_mut()) {
            if value == "{pid}" {
                *value = pid.into();
            }
        }
        let config = Config { name, kind: "attach".into(), command: String::new(), cwd: self.root.clone().unwrap_or_else(|| "/".into()), pack: pack.into(), file: None, symbol: String::new() };
        self.debug_with(debugger, "attach", arguments, config, cx);
    }

    fn debug_with(&mut self, debugger: phoenix_core::pack::Debugger, request: &'static str, arguments: serde_json::Value, config: Config, cx: &mut Context<Self>) {
        if phoenix_core::paths::which(&debugger.tool.command).is_none() {
            return cx.emit(ProjectEvent::Needs(debugger.tool));
        }
        let (sender, mut events) = futures::channel::mpsc::unbounded();
        self.cursor_stop = None;
        let (cwd, breakpoints) = (config.cwd.clone(), self.effective_breakpoints());
        let start = cx.background_executor().spawn(async move {
            dap::Session::start(&debugger, request, arguments, &cwd, breakpoints, move |event| {
                let _ = sender.unbounded_send(event);
            })
        });
        cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            match start.await {
                Ok(session) => {
                    let _ = this.update(cx, |this, cx| {
                        this.debug = Some(DebugState { session, name: config.name, thread: 1, paused: None, frames: Vec::new(), frame: 0 });
                        cx.emit(ProjectEvent::Debug);
                        cx.notify();
                    });
                }
                Err(error) => {
                    let _ = this.update(cx, |_, cx| cx.emit(ProjectEvent::Error(format!("Debugger: {error:#}"))));
                    return;
                }
            }
            while let Some(event) = events.next().await {
                if this.update(cx, |this, cx| this.on_debug_event(event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn on_debug_event(&mut self, event: dap::Event, cx: &mut Context<Self>) {
        match event {
            dap::Event::Output { text, .. } => return cx.emit(ProjectEvent::DebugOutput(text)),
            dap::Event::Running => {
                if let Some(debug) = &mut self.debug {
                    debug.paused = None;
                    debug.frames.clear();
                }
            }
            dap::Event::Stopped { reason, thread, frames } => {
                if self.cursor_stop.take().is_some() {
                    let all = self.effective_breakpoints();
                    if let Some(debug) = &self.debug {
                        debug.session.set_breakpoints(all);
                    }
                }
                if let Some(debug) = &mut self.debug {
                    // Start at the first frame inside the project, not in a runtime function.
                    let root = self.root.as_deref();
                    let inside = |f: &Frame| f.path.as_ref().is_some_and(|p| root.is_some_and(|r| p.starts_with(r)));
                    let frame = frames.iter().position(inside).unwrap_or(0);
                    if let Some(at) = frames.get(frame)
                        && let Some(path) = &at.path
                    {
                        cx.emit(ProjectEvent::Paused(path.clone(), at.line));
                    }
                    (debug.paused, debug.thread, debug.frames, debug.frame) = (Some(reason), thread, frames, frame);
                }
            }
            dap::Event::Refused { path, lines } => {
                let places = lines.iter().map(|(l, _)| (l + 1).to_string()).collect::<Vec<_>>().join(", ");
                let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
                cx.emit(ProjectEvent::Notice(format!("The program cannot stop at {name}:{places}. {}", lines[0].1)));
            }
            dap::Event::Filters(filters) => {
                // The user's earlier choices win over the debugger's defaults.
                let old = std::mem::take(&mut self.filters);
                self.filters = filters.into_iter().map(|(id, label, on)| { let on = old.iter().find(|f| f.0 == id).map_or(on, |f| f.2); (id, label, on) }).collect();
                if let Some(debug) = &self.debug {
                    debug.session.set_filters(self.filters.iter().filter(|f| f.2).map(|f| f.0.clone()).collect());
                }
            }
            dap::Event::Finished { message } => {
                self.debug = None;
                match message {
                    Some(message) => cx.emit(ProjectEvent::Error(format!("Debugger: {message}"))),
                    None => cx.emit(ProjectEvent::DebugOutput("\nProcess finished\n".into())),
                }
            }
        }
        cx.emit(ProjectEvent::Debug);
        cx.notify();
    }

    pub fn select_frame(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(debug) = &mut self.debug
            && let Some(frame) = debug.frames.get(index)
        {
            debug.frame = index;
            if let Some(path) = &frame.path {
                cx.emit(ProjectEvent::Paused(path.clone(), frame.line));
            }
            cx.emit(ProjectEvent::Debug);
            cx.notify();
        }
    }

    pub fn debug_step(&mut self, command: &'static str, cx: &mut Context<Self>) {
        if let Some(debug) = &self.debug {
            debug.session.step(command, debug.thread);
        }
        cx.notify();
    }

    pub fn stop_debugging(&mut self, cx: &mut Context<Self>) {
        if let Some(debug) = &self.debug {
            debug.session.stop();
        }
        cx.notify();
    }
}
