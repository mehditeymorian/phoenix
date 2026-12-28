//! The Agent tool window: a client for any ACP agent. It shows the work, asks before anything runs, and
//! keeps a snapshot from before the first prompt so every change can be reviewed or undone.
use crate::assets::CODE_FONT;
use crate::editor::{Editor, EditorEvent, Mode};
use crate::project::Project;
use crate::settings::Settings;
use crate::theme::Theme;
use crate::ui::*;
use crate::workspace::Workspace;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use phoenix_core::acp::{self, Agent, AgentSpec, Attachment, Choice, Event, ToolCall};
use std::collections::BTreeSet;
use std::sync::Arc;

actions!(agent, [Send, NewLine]);

enum Entry {
    User(String, Vec<String>),
    Text(String),
    Thought(String, bool),
    Tool(ToolCall, bool),
    Plan(Vec<(String, String)>),
    Permission { request: serde_json::Value, call: ToolCall, choices: Vec<Choice>, answer: Option<String> },
    Problem(String),
}

#[derive(PartialEq, Clone, Copy)]
enum State {
    Idle,
    Starting,
    Ready,
    Working,
}

pub struct AgentPanel {
    project: Entity<Project>,
    workspace: WeakEntity<Workspace>,
    pub input: Entity<Editor>,
    agent: Option<Arc<Agent>>,
    spec: Option<AgentSpec>,
    state: State,
    entries: Vec<Entry>,
    /// Sent as soon as the agent is ready.
    waiting: Option<(String, Vec<Attachment>)>,
    extra: Vec<Attachment>,
    skip_focus: bool,
    snapshot: Option<String>,
    untracked_before: BTreeSet<String>,
    pub changed: Vec<String>,
    scroll: ScrollHandle,
    stick: bool,
    generation: usize,
}

pub fn agents(cx: &App) -> Vec<AgentSpec> {
    let mut list = acp::known_agents();
    list.extend(Settings::of(cx).agents.iter().map(|a| AgentSpec {
        id: a.name.to_lowercase().replace(' ', "-"),
        name: a.name.clone(),
        command: a.command.clone(),
        args: a.args.clone(),
        note: "From your settings".into(),
    }));
    list
}

impl AgentPanel {
    pub fn new(project: Entity<Project>, workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = Editor::simple(Mode::Text, "Ask for a change or a question about this code", window, cx);
        cx.subscribe(&input, |_, _, event, cx| {
            if matches!(event, EditorEvent::Changed) {
                cx.notify();
            }
        })
        .detach();
        let preferred = Settings::of(cx).agent.clone();
        let spec = agents(cx).into_iter().find(|a| a.id == preferred);
        Self {
            project,
            workspace,
            input,
            agent: None,
            spec,
            state: State::Idle,
            entries: Vec::new(),
            waiting: None,
            extra: Vec::new(),
            skip_focus: false,
            snapshot: None,
            untracked_before: BTreeSet::new(),
            changed: Vec::new(),
            scroll: ScrollHandle::new(),
            stick: true,
            generation: 0,
        }
    }

    pub fn chosen(&self) -> Option<AgentSpec> {
        self.spec.clone()
    }

    pub fn name(&self) -> String {
        self.spec.as_ref().map_or("an agent".into(), |s| s.name.clone())
    }

    pub fn choose(&mut self, spec: AgentSpec, cx: &mut Context<Self>) {
        self.reset(cx);
        let id = spec.id.clone();
        Settings::change(cx, |s| s.agent = id);
        self.spec = Some(spec);
        self.start(cx);
    }

    /// Ends the conversation. Files keep their changes.
    /// Something was said, or is about to be sent.
    pub fn has_conversation(&self) -> bool {
        !self.entries.is_empty() || self.waiting.is_some()
    }

    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.agent = None;
        self.state = State::Idle;
        self.entries.clear();
        self.waiting = None;
        self.snapshot = None;
        self.changed.clear();
        self.project.update(cx, |p, _| p.agent_pid = None);
        cx.notify();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let (Some(spec), Some(root)) = (self.spec.clone(), self.project.read(cx).root.clone()) else { return };
        self.state = State::Starting;
        let generation = self.generation;
        let (sender, mut events) = futures::channel::mpsc::unbounded();
        let mcp = std::env::current_exe().ok().map(|exe| (exe, vec!["mcp".to_string(), root.to_string_lossy().to_string()]));
        let start = cx.background_executor().spawn(async move {
            Agent::start(spec, &root, mcp, move |event| {
                let _ = sender.unbounded_send(event);
            })
        });
        cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            let started = start.await;
            let ok = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return false;
                }
                match started {
                    Ok(agent) => {
                        this.project.update(cx, |p, _| p.agent_pid = Some(agent.pid));
                        this.agent = Some(agent);
                        true
                    }
                    Err(error) => {
                        this.state = State::Idle;
                        this.entries.push(Entry::Problem(format!("{error:#}")));
                        cx.notify();
                        false
                    }
                }
            });
            if !matches!(ok, Ok(true)) {
                return;
            }
            while let Some(event) = events.next().await {
                let alive = this.update(cx, |this, cx| {
                    let current = this.generation == generation;
                    if current {
                        this.on_event(event, cx);
                    }
                    current
                });
                if !matches!(alive, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Ready => {
                self.state = State::Ready;
                if let Some((text, attachments)) = self.waiting.take() {
                    self.submit(text, attachments, cx);
                }
            }
            Event::Text(text) => match self.entries.last_mut() {
                Some(Entry::Text(last)) => last.push_str(&text),
                _ => self.entries.push(Entry::Text(text)),
            },
            Event::Thought(text) => match self.entries.last_mut() {
                Some(Entry::Thought(last, _)) => last.push_str(&text),
                _ => self.entries.push(Entry::Thought(text, false)),
            },
            Event::Tool(call) => {
                let known = self.entries.iter_mut().rev().find_map(|e| match e {
                    Entry::Tool(old, _) if old.id == call.id => Some(old),
                    _ => None,
                });
                match known {
                    Some(old) => {
                        // Updates carry only what changed.
                        for (to, from) in [(&mut old.title, call.title), (&mut old.kind, call.kind), (&mut old.status, call.status), (&mut old.output, call.output)] {
                            if !from.is_empty() {
                                *to = from;
                            }
                        }
                        if !call.locations.is_empty() {
                            old.locations = call.locations;
                        }
                        if !call.changes.is_empty() {
                            old.changes = call.changes;
                        }
                    }
                    None => self.entries.push(Entry::Tool(call, false)),
                }
            }
            Event::Plan(plan) => match self.entries.iter_mut().rev().find(|e| matches!(e, Entry::Plan(_))) {
                Some(Entry::Plan(old)) => *old = plan,
                _ => self.entries.push(Entry::Plan(plan)),
            },
            Event::Permission { request, call, choices } => {
                self.entries.push(Entry::Permission { request, call, choices, answer: None });
                let _ = self.workspace.update(cx, |w, cx| w.agent_needs_you(cx));
            }
            Event::Read { request, path, line, limit } => {
                let text = self.read(&path, line, limit, cx);
                if let Some(agent) = &self.agent {
                    agent.answer_read(request, text);
                }
            }
            Event::Write { request, path, text } => {
                let inside = self.project.read(cx).root.as_ref().is_some_and(|r| path.starts_with(r) && !path.components().any(|c| c.as_os_str() == ".."));
                let result = if inside {
                    if let (Some(root), Ok(old)) = (self.project.read(cx).root.clone(), std::fs::read_to_string(&path)) {
                        phoenix_core::history::record(&root, &path, &old, "Before the agent's change");
                    }
                    self.project.update(cx, |p, cx| p.write_file(&path, &text, cx))
                } else {
                    Err(anyhow::anyhow!("only files inside the project can be written"))
                };
                if let Some(agent) = &self.agent {
                    agent.answer_write(request, result);
                }
            }
            Event::Finished(reason) => {
                self.state = State::Ready;
                match reason.as_str() {
                    "end_turn" => {}
                    "cancelled" => self.entries.push(Entry::Problem("Stopped.".into())),
                    "refusal" => self.entries.push(Entry::Problem("The agent declined to continue.".into())),
                    other => self.entries.push(Entry::Problem(format!("The agent stopped early ({}).", other.replace('_', " ")))),
                }
                let _ = self.workspace.update(cx, |w, cx| if !w.shown { w.agent_needs_you(cx) });
                self.find_changes(cx);
            }
            Event::Failed(message) => {
                self.state = if self.state == State::Starting { State::Idle } else { State::Ready };
                self.entries.push(Entry::Problem(message));
                self.find_changes(cx);
            }
            Event::Closed => {
                self.agent = None;
                if self.state != State::Idle {
                    self.entries.push(Entry::Problem("The agent exited. Send a message to start it again.".into()));
                }
                self.state = State::Idle;
                self.project.update(cx, |p, _| p.agent_pid = None);
            }
        }
        if self.stick {
            self.scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    /// Unsaved text wins over what is on disk, so the agent sees what the user sees.
    fn read(&self, path: &std::path::Path, line: Option<u32>, limit: Option<u32>, cx: &App) -> anyhow::Result<String> {
        let text = match self.project.read(cx).buffer(path) {
            Some(buffer) => buffer.read(cx).text().to_string(),
            None => std::fs::read_to_string(path)?,
        };
        if line.is_none() && limit.is_none() {
            return Ok(text);
        }
        let skip = line.unwrap_or(1).saturating_sub(1) as usize;
        Ok(text.split_inclusive('\n').skip(skip).take(limit.unwrap_or(u32::MAX) as usize).collect())
    }

    fn find_changes(&mut self, cx: &mut Context<Self>) {
        let (Some(repo), Some(snapshot)) = (self.project.read(cx).repo.clone(), self.snapshot.clone()) else { return };
        let before = self.untracked_before.clone();
        cx.spawn(async move |this, cx| {
            let changed = cx
                .background_executor()
                .spawn(async move {
                    let mut list = repo.changed_since(&snapshot).unwrap_or_default();
                    let status = repo.status().unwrap_or_default();
                    list.extend(status.changes.into_iter().filter(|c| c.kind == phoenix_core::git::ChangeKind::Untracked && !before.contains(&c.path)).map(|c| c.path));
                    list
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.changed = changed;
                cx.notify();
            });
        })
        .detach();
    }

    fn undo_all(&mut self, cx: &mut Context<Self>) {
        let (Some(repo), Some(snapshot)) = (self.project.read(cx).repo.clone(), self.snapshot.clone()) else { return };
        for path in std::mem::take(&mut self.changed) {
            let full = repo.root.join(&path);
            let result = match repo.text_at(&snapshot, &path) {
                Some(text) => self.project.update(cx, |p, cx| p.write_file(&full, &text, cx)),
                None => std::fs::remove_file(&full).map_err(Into::into),
            };
            if let Err(error) = result {
                self.entries.push(Entry::Problem(format!("{path}: {error:#}")));
            }
        }
        self.project.update(cx, |p, cx| p.refresh_git(cx));
        cx.notify();
    }

    /// The file in front of the user, with the selection when there is one.
    fn focus_attachment(&self, cx: &App) -> Option<Attachment> {
        if self.skip_focus {
            return None;
        }
        let editor = self.workspace.upgrade()?.read(cx).active_editor()?;
        let editor = editor.read(cx);
        let buffer = editor.buffer.read(cx);
        let path = buffer.path.clone()?;
        let selection = editor.selections.last()?.range();
        if selection.is_empty() {
            return Some(Attachment { path, lines: None, text: None });
        }
        let lines = (buffer.position(selection.start).line, buffer.position(selection.end).line);
        Some(Attachment { path, lines: Some(lines), text: Some(buffer.text()[selection].to_string()) })
    }

    pub fn attach(&mut self, attachment: Attachment, cx: &mut Context<Self>) {
        if !self.extra.contains(&attachment) {
            self.extra.push(attachment);
        }
        cx.notify();
    }

    pub fn ask_about(&mut self, text: String, attachments: Vec<Attachment>, cx: &mut Context<Self>) {
        self.send(text, attachments, cx);
    }

    fn send_input(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text(cx).trim().to_string();
        if text.is_empty() || self.state == State::Working || self.spec.is_none() {
            return;
        }
        let mut attachments: Vec<Attachment> = std::mem::take(&mut self.extra);
        attachments.extend(self.focus_attachment(cx));
        self.input.update(cx, |i, cx| i.set_value("", cx));
        self.send(text, attachments, cx);
    }

    fn send(&mut self, text: String, attachments: Vec<Attachment>, cx: &mut Context<Self>) {
        let chips = attachments.iter().map(|a| self.chip_name(a)).collect();
        self.entries.push(Entry::User(text.clone(), chips));
        self.stick = true;
        self.scroll.scroll_to_bottom();
        match self.state {
            State::Ready => self.submit(text, attachments, cx),
            _ => {
                self.waiting = Some((text, attachments));
                if self.state == State::Idle && self.spec.is_some() {
                    self.start(cx);
                }
            }
        }
        cx.notify();
    }

    fn submit(&mut self, text: String, attachments: Vec<Attachment>, cx: &mut Context<Self>) {
        let Some(agent) = self.agent.clone() else { return };
        self.state = State::Working;
        // Agents read the disk, so what is on screen goes there first.
        let dirty = self.project.read(cx).dirty_buffers(cx);
        for buffer in dirty {
            let _ = buffer.update(cx, |b, cx| b.save(cx));
        }
        let repo = self.project.read(cx).repo.clone().filter(|_| self.snapshot.is_none());
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            if let Some(repo) = repo {
                let taken = cx.background_executor().spawn(async move { (repo.snapshot().ok(), repo.status().unwrap_or_default()) }).await;
                let _ = this.update(cx, |this, _| {
                    this.snapshot = taken.0;
                    let untracked = taken.1.changes.into_iter().filter(|c| c.kind == phoenix_core::git::ChangeKind::Untracked);
                    this.untracked_before = untracked.map(|c| c.path).collect();
                });
            }
            let (sender, receiver) = futures::channel::oneshot::channel();
            let sender = std::sync::Mutex::new(Some(sender));
            let sent = agent.prompt(&text, &attachments, move |event| {
                if let Some(sender) = sender.lock().unwrap().take() {
                    let _ = sender.send(event);
                }
            });
            let event = match sent {
                Ok(()) => receiver.await.unwrap_or(Event::Closed),
                Err(error) => Event::Failed(format!("{error:#}")),
            };
            // Let text that arrived just before the answer be shown first.
            cx.background_executor().timer(std::time::Duration::from_millis(30)).await;
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation && !matches!(event, Event::Closed) {
                    this.on_event(event, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        for entry in &mut self.entries {
            if let Entry::Permission { request, answer: answer @ None, .. } = entry {
                *answer = Some("Stopped".into());
                if let Some(agent) = &self.agent {
                    agent.decide(request.clone(), None);
                }
            }
        }
        if let Some(agent) = &self.agent {
            agent.cancel();
        }
        cx.notify();
    }

    fn chip_name(&self, a: &Attachment) -> String {
        let name = a.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        match a.lines {
            Some((from, to)) if from != to => format!("{name}:{}-{}", from + 1, to + 1),
            Some((from, _)) => format!("{name}:{}", from + 1),
            None => name,
        }
    }

    // ---------------------------------------------------------------- drawing

    fn chip(&self, id: impl Into<ElementId>, text: String, cx: &App) -> Stateful<Div> {
        let theme = Theme::of(cx);
        div()
            .id(id)
            .h(px(22.))
            .px(px(7.))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .rounded(px(6.))
            .bg(theme.hover)
            .text_size(px(12.))
            .text_color(theme.muted)
            .child(small_icon("file", theme.muted).size(px(12.)))
            .child(text)
    }

    fn change_rows(&self, call: &ToolCall, cx: &App) -> Option<Div> {
        let theme = Theme::of(cx);
        let change = call.changes.first()?;
        let old = change.old.clone().unwrap_or_default();
        let hunks = phoenix_core::git::diff(&old, &change.new);
        let (old, new): (Vec<&str>, Vec<&str>) = (old.lines().collect(), change.new.lines().collect());
        let mut rows = Vec::new();
        for hunk in hunks.iter().take(12) {
            for line in old.get(hunk.old.start as usize..hunk.old.end as usize).unwrap_or_default() {
                rows.push(div().bg(theme.removed_bg).px(px(8.)).child(format!("- {}", line.replace('\t', "    "))));
            }
            for line in new.get(hunk.new.start as usize..hunk.new.end as usize).unwrap_or_default() {
                rows.push(div().bg(theme.added_bg).px(px(8.)).child(format!("+ {}", line.replace('\t', "    "))));
            }
        }
        rows.truncate(24);
        Some(div().rounded(px(6.)).overflow_hidden().font_family(CODE_FONT).text_size(px(11.5)).line_height(px(18.)).whitespace_nowrap().children(rows))
    }

    fn entry(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::of(cx).clone();
        match &self.entries[index] {
            Entry::User(text, chips) => div()
                .px(px(12.))
                .py(px(9.))
                .rounded(px(9.))
                .bg(theme.selected)
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(text.clone())
                .when(!chips.is_empty(), |d| {
                    d.child(div().flex().flex_wrap().gap(px(4.)).children(chips.iter().enumerate().map(|(i, c)| self.chip(("sent", index * 100 + i), c.clone(), cx))))
                })
                .into_any_element(),
            Entry::Text(text) => crate::markdown::render(text, cx).into_any_element(),
            Entry::Thought(text, open) => {
                let open = *open;
                div()
                    .id(("thought", index))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(theme.muted)
                    .child(div().flex().items_center().gap(px(5.)).child(small_icon(if open { "down" } else { "right" }, theme.faint).size(px(11.))).child("Thinking"))
                    .when(open, |d| d.child(div().pt(px(5.)).pl(px(16.)).child(text.clone())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(Entry::Thought(_, open)) = this.entries.get_mut(index) {
                            *open = !*open;
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            }
            Entry::Tool(call, open) => {
                let glyph = match call.kind.as_str() {
                    "edit" | "delete" | "move" => "file",
                    "execute" => "terminal",
                    "search" | "fetch" => "search",
                    "read" => "file",
                    _ => "settings",
                };
                let color = match call.status.as_str() {
                    "completed" => theme.added,
                    "failed" => theme.error,
                    _ => theme.warning,
                };
                let open = *open || (!call.changes.is_empty() && call.status != "completed");
                let target = call.locations.first().cloned().or_else(|| call.changes.first().map(|c| (c.path.clone(), None)));
                div()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .id(("tool", index))
                            .h(px(30.))
                            .px(px(9.))
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .child(small_icon(glyph, theme.muted))
                            .child(div().flex_1().min_w(px(0.)).truncate().child(call.title.replace('\n', " ")))
                            .when_some(target, |d, (path, line)| {
                                d.child(div().id(("go", index)).child(small_icon("right", theme.muted)).on_click(cx.listener(move |this, _, window, cx| {
                                    let at = line.map(|l| phoenix_core::lsp::Position { line: l.saturating_sub(1), column: 0 });
                                    let _ = this.workspace.update(cx, |w, cx| w.open_path(&path, at, true, window, cx));
                                    cx.stop_propagation();
                                })))
                            })
                            .child(div().size(px(7.)).flex_none().rounded_full().bg(color))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(Entry::Tool(_, open)) = this.entries.get_mut(index) {
                                    *open = !*open;
                                }
                                cx.notify();
                            })),
                    )
                    .when(open, |d| {
                        let output: String = call.output.lines().take(30).collect::<Vec<_>>().join("\n");
                        d.children(self.change_rows(call, cx).map(|r| r.m(px(6.)).mt(px(0.)))).when(!output.is_empty() && call.changes.is_empty(), |d| {
                            d.child(div().px(px(10.)).pb(px(8.)).font_family(CODE_FONT).text_size(px(11.5)).line_height(px(17.)).text_color(theme.muted).child(output))
                        })
                    })
                    .into_any_element()
            }
            Entry::Plan(steps) => div()
                .flex()
                .flex_col()
                .gap(px(5.))
                .children(steps.iter().map(|(text, status)| {
                    let done = status == "completed";
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(div().pt(px(2.)).child(if done {
                            small_icon("check", theme.added).into_any_element()
                        } else {
                            div().m(px(2.)).size(px(10.)).rounded_full().border_1().border_color(if status == "in_progress" { theme.accent } else { theme.faint }).into_any_element()
                        }))
                        .child(div().flex_1().min_w(px(0.)).text_color(if done { theme.muted } else { theme.text }).child(text.clone()))
                }))
                .into_any_element(),
            Entry::Permission { call, choices, answer, .. } => {
                let detail = if call.output.is_empty() { call.locations.iter().map(|(p, _)| p.to_string_lossy().to_string()).collect::<Vec<_>>().join("\n") } else { call.output.clone() };
                let card = div()
                    .p(px(11.))
                    .rounded(px(9.))
                    .border_1()
                    .border_color(if answer.is_none() { theme.accent } else { theme.border })
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().font_weight(FontWeight::MEDIUM).child(if call.title.is_empty() { "The agent asks for permission".to_string() } else { call.title.clone() }))
                    .when(!detail.is_empty(), |d| d.child(div().font_family(CODE_FONT).text_size(px(12.)).text_color(theme.muted).child(detail)))
                    .children(self.change_rows(call, cx));
                match answer {
                    Some(answer) => card.child(div().text_size(px(12.)).text_color(theme.muted).child(answer.clone())).into_any_element(),
                    None => card
                        .child(div().flex().flex_wrap().gap(px(6.)).children(choices.iter().enumerate().map(|(i, choice)| {
                            let (id, name) = (choice.id.clone(), choice.name.clone());
                            button(("choice", index * 100 + i), name.clone(), choice.kind == "allow_once", cx).on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(Entry::Permission { request, answer, .. }) = this.entries.get_mut(index) {
                                    *answer = Some(name.clone());
                                    if let Some(agent) = &this.agent {
                                        agent.decide(request.clone(), Some(&id));
                                    }
                                }
                                cx.notify();
                            }))
                        })))
                        .into_any_element(),
                }
            }
            Entry::Problem(text) => div().text_size(px(12.5)).text_color(theme.muted).child(text.clone()).into_any_element(),
        }
    }

    fn chooser(&self, cx: &mut Context<Self>) -> Div {
        let theme = Theme::of(cx).clone();
        let list = agents(cx);
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .p(px(14.))
            .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child("Choose an agent"))
            .child(div().pb(px(8.)).text_size(px(12.5)).text_color(theme.muted).child(
                "Phoenix has no AI of its own. It connects agents you already use and lets them search your project through its index.",
            ))
            .children(list.into_iter().enumerate().map(|(i, spec)| {
                let ready = phoenix_core::paths::which(&spec.command).is_some();
                let note = if ready { spec.note.clone() } else { format!("Needs {} on your PATH", if spec.command == "npx" { "Node.js" } else { &spec.command }) };
                div()
                    .id(("agent", i))
                    .px(px(11.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.border)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.hover))
                    .when(!ready, |d| d.opacity(0.55))
                    .child(div().text_size(px(13.)).child(spec.name.clone()))
                    .child(div().text_size(px(12.)).text_color(theme.muted).child(note))
                    .on_click(cx.listener(move |this, _, _, cx| this.choose(spec.clone(), cx)))
            }))
    }
}

impl Render for AgentPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let title = self.spec.as_ref().map_or("Agent".to_string(), |s| s.name.clone());
        let header = panel_header(title, cx).when(self.spec.is_some(), |d| {
            d.child(icon_button("new", "plus", "New conversation", cx).on_click(cx.listener(|this, _, _, cx| {
                this.reset(cx);
                this.start(cx);
            })))
            .child(icon_button("switch", "more", "Use another agent", cx).on_click(cx.listener(|this, _, _, cx| {
                this.reset(cx);
                this.spec = None;
            })))
        });
        let root = div().size_full().flex().flex_col().text_size(px(13.)).child(header);
        if self.project.read(cx).root.is_none() {
            return root.child(empty("Open a folder to work with an agent.", cx));
        }
        if self.spec.is_none() {
            return root.child(div().id("agents").flex_1().min_h(px(0.)).overflow_y_scroll().child(self.chooser(cx)));
        }
        let entries: Vec<AnyElement> = (0..self.entries.len()).map(|i| self.entry(i, cx)).collect();
        let status = match self.state {
            State::Starting => Some("Starting…"),
            State::Working => Some("Working…"),
            _ => None,
        };
        let conversation = div()
            .id("conversation")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, _| {
                if f32::from(event.delta.pixel_delta(px(16.), this.scroll.bounds().size).y) > 0. {
                    this.stick = false;
                } else {
                    this.stick = f32::from(this.scroll.max_offset().y + this.scroll.offset().y) < 60.;
                }
            }))
            .px(px(14.))
            .py(px(6.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .when(entries.is_empty(), |d| d.child(div().pt(px(8.)).text_color(theme.muted).child("The agent can look up symbols, usages and problems through Phoenix, so it reads less and answers faster.")))
            .children(entries.into_iter().map(|e| div().flex_none().w_full().child(e)))
            .when_some(status, |d, s| d.child(div().text_size(px(12.)).text_color(theme.muted).child(s)));
        let review = (!self.changed.is_empty() && self.state != State::Working).then(|| {
            let count = self.changed.len();
            div()
                .mx(px(10.))
                .mb(px(8.))
                .rounded(px(9.))
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .px(px(11.))
                        .py(px(7.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(div().flex_1().text_size(px(12.5)).font_weight(FontWeight::MEDIUM).child(format!("{count} file{} changed", if count == 1 { "" } else { "s" })))
                        .child(button("undo-all", "Undo all", false, cx).h(px(24.)).on_click(cx.listener(|this, _, _, cx| this.undo_all(cx))))
                        .child(button("keep", "Keep", true, cx).h(px(24.)).on_click(cx.listener(|this, _, _, cx| {
                            this.changed.clear();
                            this.snapshot = None;
                            cx.notify();
                        }))),
                )
                .child(div().id("changed").max_h(px(150.)).overflow_y_scroll().pb(px(5.)).children(self.changed.iter().enumerate().map(|(i, path)| {
                    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
                    let (path, snapshot) = (path.clone(), self.snapshot.clone().unwrap_or_else(|| "HEAD".into()));
                    div()
                        .id(("changed", i))
                        .h(px(25.))
                        .mx(px(5.))
                        .px(px(6.))
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.hover))
                        .child(file_badge(self.project.read(cx).packs.for_path(path.as_ref()).as_deref(), cx))
                        .child(div().flex_none().child(name.to_string()))
                        .child(div().flex_1().min_w(px(0.)).truncate().text_size(px(12.)).text_color(theme.faint).child(dir.to_string()))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let _ = this.workspace.update(cx, |w, cx| w.diff_since(&snapshot, &path, window, cx));
                        }))
                })))
        });
        let mut chips: Vec<AnyElement> = self
            .extra
            .iter()
            .enumerate()
            .map(|(i, a)| {
                self.chip(("extra", i), self.chip_name(a), cx)
                    .cursor_pointer()
                    .child(small_icon("close", theme.faint).size(px(10.)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.extra.remove(i);
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect();
        if let Some(a) = self.focus_attachment(cx) {
            chips.push(
                self.chip("focus", self.chip_name(&a), cx)
                    .cursor_pointer()
                    .child(small_icon("close", theme.faint).size(px(10.)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.skip_focus = true;
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        } else if self.skip_focus {
            chips.push(
                self.chip("include", "Include open file".into(), cx)
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.skip_focus = false;
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        let working = self.state == State::Working;
        let lines = self.input.read(cx).buffer.read(cx).line_count().clamp(2, 9) as f32;
        let send = div()
            .id("send")
            .size(px(27.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(7.))
            .bg(theme.accent)
            .cursor_pointer()
            .hover(|s| s.opacity(0.9))
            .child(small_icon(if working { "stop" } else { "send" }, theme.on_accent))
            .on_click(cx.listener(move |this, _, _, cx| if working { this.cancel(cx) } else { this.send_input(cx) }));
        let composer = div()
            .flex_none()
            .m(px(10.))
            .mt(px(0.))
            .p(px(10.))
            .rounded(px(10.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.editor)
            .key_context("Composer")
            .on_action(cx.listener(|this, _: &Send, _, cx| this.send_input(cx)))
            .on_action(cx.listener(|this, _: &NewLine, _, cx| this.input.update(cx, |i, cx| i.type_text("\n", cx))))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().h(px(20. * lines)).child(self.input.clone()))
            .child(div().flex().items_end().gap(px(6.)).child(div().flex_1().min_w(px(0.)).flex().flex_wrap().gap(px(4.)).children(chips)).child(send));
        root.child(conversation).children(review).child(composer)
    }
}

