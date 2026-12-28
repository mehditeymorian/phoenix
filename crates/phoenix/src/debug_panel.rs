//! The Debug window: threads, frames, values and output while a program is stopped, and the list of
//! breakpoints when none is running.
use crate::assets::CODE_FONT;
use crate::editor::{Editor, EditorEvent};
use crate::panels::list_row;
use crate::project::{Project, ProjectEvent};
use crate::theme::Theme;
use crate::ui::*;
use crate::workspace::{MenuItem, Workspace};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use phoenix_core::dap::Variable;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

struct Row {
    depth: usize,
    key: String,
    /// What holds it, for changing its value.
    container: i64,
    item: Variable,
}

pub struct DebugPanel {
    project: Entity<Project>,
    workspace: WeakEntity<Workspace>,
    children: HashMap<i64, Vec<Variable>>,
    scopes: Vec<Variable>,
    open: HashSet<String>,
    frame: Option<i64>,
    lines: Vec<String>,
    partial: bool,
    /// Results of the project's watches, in the same order.
    watched: Vec<Variable>,
    evaluate: Entity<Editor>,
    editing: Option<(String, Entity<Editor>, Subscription)>,
    console: UniformListScrollHandle,
    threads: Vec<(i64, String)>,
    /// Values at the last stop, to show what changed since.
    before: HashMap<String, String>,
    now: HashMap<String, String>,
}

impl DebugPanel {
    pub fn new(project: Entity<Project>, workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&project, |this: &mut Self, _, event, cx| match event {
            ProjectEvent::Debug => this.sync(cx),
            ProjectEvent::DebugOutput(text) => this.print(text, cx),
            _ => {}
        })
        .detach();
        let evaluate = Editor::field("Evaluate or watch an expression", window, cx);
        cx.subscribe(&evaluate, |this: &mut Self, field, event, cx| {
            if matches!(event, EditorEvent::Confirm) {
                let text = field.read(cx).text(cx);
                this.watch(text, cx);
            }
        })
        .detach();
        Self {
            project,
            workspace,
            children: HashMap::new(),
            scopes: Vec::new(),
            open: HashSet::new(),
            frame: None,
            lines: Vec::new(),
            partial: false,
            watched: Vec::new(),
            evaluate,
            editing: None,
            console: UniformListScrollHandle::new(),
            threads: Vec::new(),
            before: HashMap::new(),
            now: HashMap::new(),
        }
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.partial = false;
        self.before.clear();
        self.now.clear();
    }

    fn print(&mut self, text: &str, cx: &mut Context<Self>) {
        for piece in text.split_inclusive('\n') {
            let line = piece.trim_end_matches(['\n', '\r']).replace('\t', "    ");
            if self.partial && let Some(last) = self.lines.last_mut() {
                last.push_str(&line);
            } else {
                self.lines.push(line);
            }
            self.partial = !piece.ends_with('\n');
        }
        let extra = self.lines.len().saturating_sub(20_000);
        self.lines.drain(..extra);
        self.console.scroll_to_bottom();
        cx.notify();
    }

    fn sync(&mut self, cx: &mut Context<Self>) {
        let state = self.project.read(cx).debug.as_ref().map(|d| (d.session.clone(), d.frames.get(d.frame).map(|f| f.id), d.paused.is_some()));
        let Some((session, frame, paused)) = state else {
            self.scopes.clear();
            self.children.clear();
            self.threads.clear();
            self.frame = None;
            self.show_values(cx);
            return cx.notify();
        };
        if !paused {
            self.frame = None;
            self.show_values(cx);
            return cx.notify();
        }
        if self.frame == frame {
            return cx.notify();
        }
        self.frame = frame;
        self.children.clear();
        self.editing = None;
        self.before = std::mem::take(&mut self.now);
        let Some(frame) = frame else { return };
        let answer = ask(|reply| session.scopes(frame, reply));
        cx.spawn(async move |this, cx| {
            if let Ok(scopes) = answer.await {
                let _ = this.update(cx, |this, cx| {
                    for scope in &scopes {
                        this.open.insert(scope.name.clone());
                        this.load(scope.reference, cx);
                    }
                    this.scopes = scopes;
                    cx.notify();
                });
            }
        })
        .detach();
        // Fetched after the stop is on screen, so stepping never waits for a long list.
        let threads = ask(|reply| session.threads(reply));
        cx.spawn(async move |this, cx| {
            if let Ok(threads) = threads.await {
                let _ = this.update(cx, |this, cx| {
                    this.threads = threads;
                    cx.notify();
                });
            }
        })
        .detach();
        self.refresh_watches(cx);
        cx.notify();
    }

    fn load(&mut self, reference: i64, cx: &mut Context<Self>) {
        if reference == 0 || self.children.contains_key(&reference) {
            return;
        }
        let Some(session) = self.project.read(cx).debug.as_ref().map(|d| d.session.clone()) else { return };
        let answer = ask(|reply| session.variables(reference, reply));
        cx.spawn(async move |this, cx| {
            if let Ok(variables) = answer.await {
                let _ = this.update(cx, |this, cx| {
                    if this.scopes.iter().any(|s| s.reference == reference) {
                        this.now.extend(variables.iter().map(|v| (v.name.clone(), v.value.clone())));
                    }
                    this.children.insert(reference, variables);
                    this.show_values(cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Puts the values of the current frame beside the code that uses them.
    fn show_values(&self, cx: &mut Context<Self>) {
        let values: Vec<(String, String, bool)> = if self.frame.is_none() {
            Vec::new()
        } else {
            let list = self.scopes.iter().filter_map(|s| self.children.get(&s.reference)).flatten();
            list.map(|v| (v.name.clone(), short(&v.value), self.before.get(&v.name).is_some_and(|b| *b != v.value))).collect()
        };
        let weak = self.workspace.clone();
        cx.defer(move |cx| {
            let _ = weak.update(cx, |w, cx| w.show_values(values, cx));
        });
    }

    /// Where an expression is typed.
    pub fn field(&self, cx: &App) -> FocusHandle {
        self.evaluate.read(cx).focus.clone()
    }

    pub fn watch(&mut self, text: String, cx: &mut Context<Self>) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.project.update(cx, |p, _| {
            if !p.watches.contains(&text) {
                p.watches.push(text);
            }
            p.save_debug();
        });
        self.evaluate.update(cx, |e, cx| e.set_value("", cx));
        self.refresh_watches(cx);
    }

    fn refresh_watches(&mut self, cx: &mut Context<Self>) {
        let names = self.project.read(cx).watches.clone();
        self.watched = names.iter().map(|n| Variable { name: n.clone(), value: "…".into(), kind: String::new(), reference: 0 }).collect();
        let session = self.project.read(cx).debug.as_ref().filter(|d| d.paused.is_some()).map(|d| d.session.clone());
        let Some(session) = session else {
            self.watched.iter_mut().for_each(|w| w.value = "not running".into());
            return cx.notify();
        };
        for (i, name) in names.into_iter().enumerate() {
            let frame = self.frame;
            let answer = ask(|reply| session.evaluate(&name, frame, "watch", reply));
            cx.spawn(async move |this, cx| {
                let result = answer.await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(slot) = this.watched.get_mut(i).filter(|w| w.name == name) {
                        *slot = match result {
                            Ok(Ok(value)) => value,
                            Ok(Err(error)) => Variable { name, value: format!("{error:#}"), kind: "error".into(), reference: 0 },
                            Err(_) => Variable { name, value: "not available".into(), kind: "error".into(), reference: 0 },
                        };
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn rows(&self) -> Vec<Row> {
        fn walk(panel: &DebugPanel, list: &[Variable], container: i64, depth: usize, prefix: &str, out: &mut Vec<Row>) {
            for item in list {
                let key = if prefix.is_empty() { item.name.clone() } else { format!("{prefix}/{}", item.name) };
                let open = panel.open.contains(&key) && depth < 24;
                let children = open.then(|| panel.children.get(&item.reference)).flatten();
                out.push(Row { depth, key: key.clone(), container, item: item.clone() });
                if let Some(children) = children {
                    walk(panel, children, item.reference, depth + 1, &key, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(self, &self.watched, 0, 0, "watch:", &mut out);
        walk(self, &self.scopes, 0, 0, "", &mut out);
        out
    }

    fn edit_value(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) {
        let field = Editor::field("", window, cx);
        let (container, name, value) = (row.container, row.item.name.clone(), row.item.value.clone());
        field.update(cx, |f, cx| f.set_value(&value, cx));
        let subscription = cx.subscribe(&field, move |this: &mut Self, field, event, cx| match event {
            EditorEvent::Confirm => {
                let text = field.read(cx).text(cx);
                this.editing = None;
                let Some(session) = this.project.read(cx).debug.as_ref().map(|d| d.session.clone()) else { return };
                let answer = ask(|reply| session.set_variable(container, &name, &text, reply));
                cx.spawn(async move |this, cx| {
                    let result = answer.await;
                    let _ = this.update(cx, |this, cx| {
                        if let Ok(Err(error)) = result {
                            let _ = this.workspace.update(cx, |w, cx| w.show_toast(format!("{error:#}"), true, cx));
                        }
                        // One value can show in several places: read them all again.
                        this.frame = None;
                        this.sync(cx);
                    });
                })
                .detach();
                cx.notify();
            }
            EditorEvent::Cancelled => {
                this.editing = None;
                cx.notify();
            }
            _ => {}
        });
        let focus = field.read(cx).focus.clone();
        window.focus(&focus, cx);
        self.editing = Some((row.key.clone(), field, subscription));
        cx.notify();
    }

    fn row_menu(&mut self, row: &Row, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let copy = row.item.value.clone();
        let mut items = vec![MenuItem::new("Copy value", move |_, _, cx| cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(copy.clone())))];
        let weak = cx.entity().downgrade();
        if let Some(name) = row.key.strip_prefix("watch:/").filter(|k| !k.contains('/')).map(str::to_string) {
            items.push(MenuItem::new("Stop watching", move |_, _, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.project.update(cx, |p, _| {
                        p.watches.retain(|w| *w != name);
                        p.save_debug();
                    });
                    this.refresh_watches(cx);
                });
            }));
        } else if row.container != 0 {
            let name = row.item.name.clone();
            items.push(MenuItem::new("Watch", move |_, _, cx| {
                let _ = weak.update(cx, |this, cx| this.watch(name.clone(), cx));
            }));
        }
        let _ = self.workspace.update(cx, |w, cx| w.show_menu(at, items, window, cx));
    }

    fn pick_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (threads, project) = (self.threads.clone(), self.project.clone());
        let _ = self.workspace.update(cx, |w, cx| w.pick_thread(threads, project, window, cx));
    }

    /// With nothing running, the window is a list of what will stop the next run.
    fn render_breakpoints(&self, cx: &mut Context<Self>) -> Div {
        let theme = Theme::of(cx).clone();
        let project = self.project.read(cx);
        let packs = project.packs.clone();
        let mut rows = Vec::new();
        for (path, lines) in &project.breakpoints {
            for (line, b) in lines {
                rows.push((path.clone(), project.relative(path), *line, b.clone(), packs.for_path(path)));
            }
        }
        if rows.is_empty() {
            return empty("Click beside a line number to set a breakpoint. Right-click it for conditions and messages.", cx);
        }
        let rows = rows.into_iter().enumerate().map(|(i, (path, shown, line, b, pack))| {
            let (open, toggle, edit, drop) = (path.clone(), (path.clone(), b.clone()), (path.clone(), b.clone()), path);
            list_row(("breakpoint", i), false, cx)
                .child(checkbox(("breakpoint-on", i), b.on, cx).on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    let (path, mut b) = toggle.clone();
                    b.on = !b.on;
                    this.project.update(cx, |p, cx| p.put_breakpoint(&path, line, Some(b), cx));
                })))
                .child(file_badge(pack.as_deref(), cx))
                .child(div().flex_none().max_w(relative(0.5)).truncate().when(!b.on, |d| d.text_color(theme.muted)).child(format!("{shown}:{}", line + 1)))
                .child(div().flex_1().min_w(px(0.)).truncate().text_size(px(12.)).text_color(theme.warning).child(b.describe()))
                .child(icon_button(("breakpoint-edit", i), "settings", "Condition, hits, message", cx).size(px(21.)).on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    let (path, b) = edit.clone();
                    let _ = this.workspace.update(cx, |w, cx| w.edit_breakpoint(path, line, b, window, cx));
                })))
                .child(icon_button(("breakpoint-drop", i), "close", "Remove", cx).size(px(21.)).on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.project.update(cx, |p, cx| p.put_breakpoint(&drop, line, None, cx));
                })))
                .on_click(cx.listener(move |this, _, window, cx| {
                    let _ = this.workspace.update(cx, |w, cx| w.open_path(&open, Some(phoenix_core::lsp::Position { line, column: 0 }), true, window, cx));
                }))
        });
        div().size_full().flex().flex_col().px(px(6.)).py(px(4.)).children(rows.collect::<Vec<_>>())
    }
}

/// The start of a value, short enough to sit beside code.
pub fn short(value: &str) -> String {
    let flat = value.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(64) {
        Some((end, _)) => format!("{}…", &flat[..end]),
        None => flat,
    }
}

impl Render for DebugPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let project = self.project.read(cx);
        let root = project.root.clone();
        let (muted, filters) = (project.muted, project.filters.clone());
        let (title, frames, frame, thread, paused, active) = match &project.debug {
            Some(d) => (d.name.clone(), d.frames.clone(), d.frame, d.thread, d.paused.clone(), true),
            None => ("Debug".into(), Vec::new(), 0, 0, None, false),
        };
        let stopped = paused.is_some();
        let step = |id: &'static str, glyph: &str, tip: &str, command: &'static str, on: bool, cx: &mut Context<Self>| {
            icon_button(id, glyph, tip.to_string(), cx).when(!on, |d| d.opacity(0.35)).on_click(cx.listener(move |this, _, _, cx| {
                if on {
                    this.project.update(cx, |p, cx| p.debug_step(command, cx))
                }
            }))
        };
        let header = panel_header(match &paused {
            Some(reason) => format!("{title}, {reason}"),
            None if active && project.has_checks() => format!("{title}, running slowly: conditions are checked on every pass"),
            None if active => format!("{title}, running"),
            None => title,
        }, cx)
        .when(active, |d| {
            d.child(step("resume", "resume", "Resume (F9)", "continue", stopped, cx))
                .child(step("pause", "pause", "Pause", "pause", !stopped, cx))
                .child(step("over", "step-over", "Step over (F8)", "next", stopped, cx))
                .child(step("into", "step-into", "Step into (F7)", "stepIn", stopped, cx))
                .child(step("out", "step-out", "Step out (Shift+F8)", "stepOut", stopped, cx))
                .child(icon_button("cursor", "locate", "Run to the caret (Alt+F9)", cx).when(!stopped, |d| d.opacity(0.35)).on_click(cx.listener(|this, _, _, cx| {
                    let _ = this.workspace.update(cx, |w, cx| w.run_to_cursor(cx));
                })))
        })
        .child(icon_button("mute", "mute", if muted { "Listen to breakpoints again" } else { "Ignore all breakpoints" }, cx).when(muted, |d| d.bg(theme.selected)).on_click(cx.listener(|this, _, _, cx| {
            this.project.update(cx, |p, cx| p.toggle_muted(cx))
        })))
        .when(!filters.is_empty(), |d| {
            d.child(icon_button("filters", "filter", "Errors to stop at", cx).on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                let items = this.project.read(cx).filters.iter().map(|(id, label, on)| {
                    let (project, id) = (this.project.clone(), id.clone());
                    MenuItem::new(format!("{}{label}", if *on { "\u{2713}  " } else { "      " }), move |_, _, cx| project.update(cx, |p, cx| p.toggle_filter(&id, cx)))
                });
                let items = items.collect();
                let _ = this.workspace.update(cx, |w, cx| w.show_menu(event.position(), items, window, cx));
            })))
        })
        .when(active, |d| d.child(icon_button("stop", "stop", "Stop", cx).on_click(cx.listener(|this, _, _, cx| this.project.update(cx, |p, cx| p.stop_debugging(cx))))));
        let current = self.threads.iter().find(|t| t.0 == thread).map(|t| t.1.clone());
        let several = self.threads.len();
        let picker = current.filter(|_| stopped && several > 1).map(|name| {
            list_row("thread", false, cx)
                .child(div().flex_1().min_w(px(0.)).truncate().text_size(px(12.)).child(name))
                .child(div().flex_none().text_size(px(12.)).text_color(theme.accent).child(format!("{several} threads")))
                .child(small_icon("down", theme.muted).size(px(11.)))
                .on_click(cx.listener(|this, _, window, cx| this.pick_thread(window, cx)))
        });
        let stack = div().id("frames").px(px(6.)).w(px(270.)).flex_none().h_full().overflow_y_scroll().py(px(4.)).children(picker).children(frames.iter().enumerate().map(|(i, f)| {
            let place = f.path.as_ref().and_then(|p| p.file_name()).map(|n| format!("{}:{}", n.to_string_lossy(), f.line + 1)).unwrap_or_default();
            let name = f.name.rsplit('/').next().unwrap_or(&f.name).to_string();
            // Frames of libraries and the runtime stay readable but step back.
            let own = f.path.as_ref().is_some_and(|p| root.as_ref().is_some_and(|r| p.starts_with(r)));
            list_row(("frame", i), i == frame, cx)
                .when(!own, |d| d.text_color(theme.faint))
                .child(div().min_w(px(0.)).flex_1().truncate().child(name))
                .child(div().flex_none().text_size(px(12.)).text_color(theme.faint).child(place))
                .on_click(cx.listener(move |this, _, _, cx| this.project.update(cx, |p, cx| p.select_frame(i, cx))))
        }));
        let rows: Vec<Row> = self.rows();
        let count = rows.len();
        let values = uniform_list(
            "values",
            count,
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let theme = Theme::of(cx).clone();
                range
                    .map(|i| {
                        let row = &rows[i];
                        let (key, v, depth) = (row.key.clone(), row.item.clone(), row.depth);
                        let watch = key.starts_with("watch:");
                        let expandable = v.reference != 0;
                        let open = this.open.contains(&key);
                        let changed = depth == 1 && !watch && this.before.get(&v.name).is_some_and(|b| *b != v.value);
                        let editing = this.editing.as_ref().filter(|e| e.0 == key).map(|e| e.1.clone());
                        let reference = v.reference;
                        let copy = || Row { depth, key: key.clone(), container: row.container, item: v.clone() };
                        let (edit, menu, toggle) = (copy(), copy(), key.clone());
                        list_row(("variable", i), false, cx)
                            .pl(px(8. + depth as f32 * 14.))
                            .font_family(CODE_FONT)
                            .text_size(px(12.))
                            .child(if expandable { small_icon(if open { "down" } else { "right" }, theme.muted).size(px(12.)).into_any_element() } else { div().size(px(12.)).into_any_element() })
                            .child(div().flex_none().text_color(if watch && depth == 0 { theme.accent } else if depth == 0 { theme.muted } else { theme.code(phoenix_core::pack::Style::Field) }).child(v.name.clone()))
                            .when(!v.value.is_empty() || editing.is_some(), |d| d.child(div().flex_none().text_color(theme.faint).child("=")))
                            .child(match editing {
                                Some(field) => div().flex_1().h(px(21.)).px(px(5.)).flex().items_center().rounded(px(5.)).border_1().border_color(theme.accent).child(field).into_any_element(),
                                None => div().min_w(px(0.)).truncate().when(changed, |d| d.text_color(theme.warning)).when(v.kind == "error", |d| d.text_color(theme.error)).child(v.value.replace('\n', " ")).into_any_element(),
                            })
                            .child(div().flex_1().min_w(px(0.)).truncate().text_right().text_color(theme.faint).child(if v.kind == "error" { String::new() } else { v.kind.clone() }))
                            .on_mouse_down(MouseButton::Right, cx.listener(move |this, event: &MouseDownEvent, window, cx| this.row_menu(&menu, event.position, window, cx)))
                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                if event.click_count() == 2 && edit.container != 0 {
                                    return this.edit_value(&edit, window, cx);
                                }
                                if expandable {
                                    if !this.open.remove(&toggle) {
                                        this.open.insert(toggle.clone());
                                        this.load(reference, cx);
                                    }
                                    cx.notify();
                                }
                            }))
                            .into_any_element()
                    })
                    .collect()
            }),
        )
        .px(px(6.))
        .py(px(4.))
        .flex_1();
        let variables = div()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .flex_col()
            .border_x_1()
            .border_color(theme.border)
            .child(div().h(px(34.)).flex_none().px(px(14.)).flex().items_center().border_b_1().border_color(theme.border).child(self.evaluate.clone()))
            .child(values);
        let output = uniform_list(
            "console",
            self.lines.len(),
            cx.processor(|this, range: Range<usize>, _, _| range.map(|i| div().h(px(18.)).px(px(12.)).whitespace_nowrap().child(this.lines[i].clone()).into_any_element()).collect()),
        )
        .track_scroll(&self.console)
        .flex_1()
        .h_full()
        .font_family(CODE_FONT)
        .text_size(px(12.));
        let body = div().flex_1().min_h(px(0.)).flex().border_t_1().border_color(theme.border);
        let body = if active {
            body.child(stack).child(variables).child(output)
        } else {
            let list = div().id("breakpoints").flex_1().min_w(px(0.)).h_full().overflow_y_scroll().child(self.render_breakpoints(cx));
            body.child(list).when(!self.lines.is_empty(), |d| d.child(div().w(px(1.)).h_full().bg(theme.border)).child(output))
        };
        div().size_full().flex().flex_col().child(header).child(body)
    }
}

// ---------------------------------------------------------------- one breakpoint

pub struct Done;
impl EventEmitter<Done> for BreakpointEdit {}

/// Asks what a breakpoint should do.
pub struct BreakpointEdit {
    project: Entity<Project>,
    path: std::path::PathBuf,
    line: u32,
    fields: [Entity<Editor>; 3],
    pub focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl BreakpointEdit {
    pub fn new(project: Entity<Project>, path: std::path::PathBuf, line: u32, b: phoenix_core::dap::Breakpoint, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let fields = [("such as  total > 100", &b.condition), ("such as  10  or  % 5", &b.hits), ("such as  total is {total}", &b.log)].map(|(hint, value)| {
            let field = Editor::field(hint, window, cx);
            if !value.is_empty() {
                field.update(cx, |f, cx| f.set_value(value, cx));
            }
            field
        });
        let subscriptions = fields.iter().map(|f| cx.subscribe(f, |this: &mut Self, _, event, cx| match event {
            EditorEvent::Confirm => this.save(cx),
            EditorEvent::Cancelled => cx.emit(Done),
            _ => {}
        })).collect();
        let focus = fields[0].read(cx).focus.clone();
        Self { project, path, line, fields, focus, _subscriptions: subscriptions }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let [condition, hits, log] = [0, 1, 2].map(|i| self.fields[i].read(cx).text(cx).trim().to_string());
        let (path, line) = (self.path.clone(), self.line);
        self.project.update(cx, |p, cx| p.put_breakpoint(&path, line, Some(phoenix_core::dap::Breakpoint { on: true, condition, hits, log }), cx));
        cx.emit(Done);
    }
}

impl Render for BreakpointEdit {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let row = |label: &str, i: usize| {
            div().flex().items_center().gap(px(12.)).child(div().w(px(120.)).flex_none().text_right().text_size(px(12.5)).text_color(theme.muted).child(label.to_string())).child(
                div().flex_1().h(px(29.)).px(px(9.)).flex().items_center().rounded(px(7.)).border_1().border_color(theme.border).bg(theme.editor).font_family(CODE_FONT).child(self.fields[i].clone()),
            )
        };
        let name = self.path.file_name().unwrap_or_default().to_string_lossy().to_string();
        popup(cx)
            .w(px(500.))
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(div().pr(px(BUTTONS - 10.)).truncate().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(format!("Breakpoint at {name}:{}", self.line + 1)))
            .child(row("Stop only if", 0))
            .child(row("From this hit on", 1))
            .child(row("Print, do not stop", 2))
            .child(
                div()
                    .pt(px(4.))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(button("cancel", "Cancel", false, cx).on_click(cx.listener(|_, _, _, cx| cx.emit(Done))))
                    .child(button("save", "Save", true, cx).on_click(cx.listener(|this, _, _, cx| this.save(cx)))),
            )
    }
}
