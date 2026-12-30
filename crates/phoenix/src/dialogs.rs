//! Find in Files, the find bar inside an editor, and settings.
use crate::assets::CODE_FONT;
use crate::buffer::Selection;
use crate::editor::{self, Editor, EditorEvent, Mode, Reveal};
use crate::keymap;
use crate::panels::Hit;
use crate::project::Project;
use crate::settings::Settings;
use crate::theme::Theme;
use crate::ui::*;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use phoenix_core::index::{TextHit, TextQuery};
use phoenix_core::lsp::Position;
use phoenix_core::pack;
use phoenix_core::tools::{self, Found, Package};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

fn toggle(id: &'static str, label: &'static str, tip: &'static str, on: bool, cx: &App) -> Stateful<Div> {
    let theme = Theme::of(cx).clone();
    div()
        .id(id)
        .h(px(24.))
        .min_w(px(26.))
        .px(px(5.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .font_family(CODE_FONT)
        .text_size(px(12.))
        .text_color(if on { theme.accent } else { theme.muted })
        .when(on, |d| d.bg(theme.selected))
        .when(!on, |d| d.hover(move |s| s.bg(theme.hover)))
        .tooltip(move |_, cx| tooltip(tip.into(), cx))
        .child(label)
}

// ---------------------------------------------------------------- find in files

pub enum FindEvent {
    Open(PathBuf, Position),
    /// Keep the results in the Find window.
    Pin(String, Vec<Hit>),
    Close,
}

pub struct FindDialog {
    project: Entity<Project>,
    pub query: Entity<Editor>,
    mask: Entity<Editor>,
    case: bool,
    word: bool,
    regex: bool,
    hits: Vec<TextHit>,
    more: bool,
    files: usize,
    took: Option<Duration>,
    problem: Option<String>,
    selected: usize,
    list: UniformListScrollHandle,
    preview: Option<(PathBuf, Entity<Editor>)>,
    cancel: Arc<AtomicBool>,
    search: Task<()>,
}

impl EventEmitter<FindEvent> for FindDialog {}

impl FindDialog {
    pub fn new(project: Entity<Project>, initial: &str, mask: Option<String>, window: &mut Window, cx: &mut App) -> Entity<Self> {
        let query = Editor::field("Text to find", window, cx);
        let mask_field = Editor::field("*.go, !*_test.go", window, cx);
        if let Some(mask) = mask.filter(|m| !m.is_empty()) {
            mask_field.update(cx, |m, cx| m.set_value(&mask, cx));
        }
        let dialog = cx.new(|cx| {
            for field in [&query, &mask_field] {
                cx.subscribe_in(field, window, |this: &mut Self, _, event, window, cx| match event {
                    EditorEvent::Changed => this.run(window, cx),
                    EditorEvent::Confirm => this.open(cx),
                    EditorEvent::Cancelled => cx.emit(FindEvent::Close),
                    _ => {}
                })
                .detach();
            }
            Self {
                project,
                query: query.clone(),
                mask: mask_field,
                case: false,
                word: false,
                regex: false,
                hits: Vec::new(),
                more: false,
                files: 0,
                took: None,
                problem: None,
                selected: 0,
                list: UniformListScrollHandle::new(),
                preview: None,
                cancel: Arc::default(),
                search: Task::ready(()),
            }
        });
        if !initial.is_empty() {
            query.update(cx, |q, cx| q.set_value(initial, cx));
        }
        dialog
    }

    fn run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        let query = TextQuery {
            pattern: self.query.read(cx).text(cx),
            regex: self.regex,
            case_sensitive: self.case,
            whole_word: self.word,
            file_mask: self.mask.read(cx).text(cx),
        };
        let project = self.project.read(cx);
        let Some(index) = project.index.clone() else { return };
        let unsaved = project.unsaved();
        self.search = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(40)).await;
            let started = Instant::now();
            let short = query.pattern.len() < 2;
            let result = cx
                .background_executor()
                .spawn(async move { if short { Ok((Vec::new(), false)) } else { index.search(&query, &unsaved, 2000, &cancel) } })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok((hits, more)) => {
                        let mut files = 0;
                        for (i, hit) in hits.iter().enumerate() {
                            files += (i == 0 || hits[i - 1].path != hit.path) as usize;
                        }
                        (this.hits, this.more, this.files, this.problem) = (hits, more, files, None);
                        this.took = (!short).then(|| started.elapsed());
                    }
                    Err(error) => {
                        this.hits.clear();
                        this.problem = Some(format!("{error}").lines().last().unwrap_or_default().to_string());
                    }
                }
                this.selected = 0;
                this.list.scroll_to_item(0, ScrollStrategy::Top);
                this.show(window, cx);
                cx.notify();
            });
        });
    }

    fn full_path(&self, hit: &TextHit, cx: &App) -> PathBuf {
        self.project.read(cx).root.clone().unwrap_or_default().join(&hit.path)
    }

    /// The preview is a real editor, so what you find can be changed without leaving the dialog.
    fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hit) = self.hits.get(self.selected).cloned() else {
            self.preview = None;
            return;
        };
        let path = self.full_path(&hit, cx);
        if self.preview.as_ref().is_none_or(|(p, _)| *p != path) {
            let Ok(buffer) = self.project.update(cx, |p, cx| p.open_buffer(&path, cx)) else { return };
            let project = self.project.downgrade();
            self.preview = Some((path, cx.new(|cx| Editor::new(buffer, Some(project), Mode::Code, window, cx))));
        }
        let Some((_, editor)) = &self.preview else { return };
        editor.update(cx, |e, cx| {
            let buffer = e.buffer.read(cx);
            // Long lines are shortened in results; find the match again in the full line.
            let line = buffer.line(hit.line as usize);
            let needle = &hit.text[hit.range.clone()];
            let column = if line.starts_with(&hit.text[..hit.range.end]) { hit.range.start } else { line.find(needle).unwrap_or(0) };
            let start = buffer.line_range(hit.line as usize).start + column;
            e.matches = vec![start..start + needle.len()];
            e.select(vec![Selection::caret(start)], Reveal::Center, cx);
        });
    }

    fn step(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.hits.is_empty() {
            self.selected = (self.selected as isize + delta).clamp(0, self.hits.len() as isize - 1) as usize;
            self.list.scroll_to_item(self.selected, ScrollStrategy::Nearest);
            self.show(window, cx);
            cx.notify();
        }
    }

    fn open(&mut self, cx: &mut Context<Self>) {
        if let Some(hit) = self.hits.get(self.selected) {
            cx.emit(FindEvent::Open(self.full_path(hit, cx), Position { line: hit.line, column: hit.range.start as u32 }));
        }
    }

    fn pin(&mut self, cx: &mut Context<Self>) {
        let hits = self
            .hits
            .iter()
            .map(|h| Hit { path: self.full_path(h, cx), start: Position { line: h.line, column: h.range.start as u32 }, text: h.text.clone(), range: h.range.clone() })
            .collect();
        cx.emit(FindEvent::Pin(format!("\"{}\"", self.query.read(cx).text(cx)), hits));
    }
}

impl Render for FindDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let summary = match (&self.problem, self.took) {
            (Some(problem), _) => problem.clone(),
            (None, Some(took)) => format!(
                "{}{} matches in {} files, {} ms",
                self.hits.len(),
                if self.more { "+" } else { "" },
                self.files,
                took.as_millis().max(1)
            ),
            _ => String::new(),
        };
        let flag = |this: &mut Self, which: u8| match which {
            0 => this.case = !this.case,
            1 => this.word = !this.word,
            _ => this.regex = !this.regex,
        };
        let top = div()
            .h(px(42.))
            .pl(px(14.))
            .pr(px(BUTTONS + 4.))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child("Find in Files"))
            .child(div().flex_1().min_w(px(0.)).truncate().text_size(px(12.)).text_color(if self.problem.is_some() { theme.error } else { theme.muted }).child(summary))
            .child(div().text_size(px(12.)).text_color(theme.muted).child("Files"))
            .child(div().w(px(200.)).h(px(26.)).px(px(8.)).flex().items_center().rounded(px(6.)).border_1().border_color(theme.border).child(self.mask.clone()));
        let row = div()
            .h(px(42.))
            .px(px(14.))
            .flex()
            .items_center()
            .gap(px(6.))
            .border_y_1()
            .border_color(theme.border)
            .child(icon("search", theme.muted))
            .child(div().flex_1().px(px(4.)).child(self.query.clone()))
            .child(toggle("case", "Cc", "Match case", self.case, cx).on_click(cx.listener(move |this, _, window, cx| {
                flag(this, 0);
                this.run(window, cx)
            })))
            .child(toggle("word", "W", "Whole words", self.word, cx).on_click(cx.listener(move |this, _, window, cx| {
                flag(this, 1);
                this.run(window, cx)
            })))
            .child(toggle("regex", ".*", "Regular expression", self.regex, cx).on_click(cx.listener(move |this, _, window, cx| {
                flag(this, 2);
                this.run(window, cx)
            })));
        let list = uniform_list(
            "found",
            self.hits.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                let theme = Theme::of(cx).clone();
                range
                    .filter(|i| *i < this.hits.len())
                    .map(|i| {
                        let hit = &this.hits[i];
                        let lead = (hit.text.len() - hit.text.trim_start().len()).min(hit.range.start);
                        let text = hit.text[lead..].replace('\t', " ");
                        let mark = hit.range.start - lead..hit.range.end - lead;
                        let style = HighlightStyle { background_color: Some(theme.warning.opacity(0.28)), ..Default::default() };
                        let on = i == this.selected;
                        let name = hit.path.rsplit('/').next().unwrap_or_default().to_string();
                        div()
                            .id(i)
                            .h(px(25.))
                            .w_full()
                            .px(px(8.))
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .when(on, |d| d.bg(theme.selected))
                            .when(!on, |d| d.hover(|s| s.bg(theme.hover)))
                            .child(div().flex_1().min_w(px(0.)).truncate().font_family(CODE_FONT).text_size(px(12.)).child(StyledText::new(text).with_highlights([(mark, style)])))
                            .child(div().flex_none().max_w(px(260.)).truncate().text_size(px(12.)).text_color(theme.muted).child(format!("{name} {}", hit.line + 1)))
                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                this.selected = i;
                                this.show(window, cx);
                                if event.click_count() > 1 {
                                    this.open(cx);
                                }
                                cx.notify();
                            }))
                            .into_any_element()
                    })
                    .collect()
            }),
        ).px(px(6.))
        .track_scroll(&self.list)
        .size_full();
        let path = self.hits.get(self.selected).map(|h| h.path.clone()).unwrap_or_default();
        let viewport = window.viewport_size();
        let preview = self.preview.as_ref().map(|(_, editor)| {
            div()
                .flex_1()
                .min_h(px(0.))
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(theme.border)
                .bg(theme.editor)
                .child(div().h(px(28.)).flex_none().px(px(14.)).flex().items_center().text_size(px(12.)).text_color(theme.muted).child(path))
                .child(div().flex_1().min_h(px(0.)).child(editor.clone()))
        });
        let footer = div()
            .h(px(44.))
            .flex_none()
            .px(px(12.))
            .flex()
            .items_center()
            .justify_end()
            .gap(px(8.))
            .border_t_1()
            .border_color(theme.border)
            .child(button("pin", "Open in Find window", false, cx).on_click(cx.listener(|this, _, _, cx| this.pin(cx))));
        popup(cx)
            .w((viewport.width * 0.72).max(px(640.)).min(px(1100.)))
            .h((viewport.height * 0.78).min(px(820.)))
            .overflow_hidden()
            .flex()
            .flex_col()
            .key_context("FindDialog")
            .on_action(cx.listener(|this, _: &editor::Up, window, cx| this.step(-1, window, cx)))
            .on_action(cx.listener(|this, _: &editor::Down, window, cx| this.step(1, window, cx)))
            .on_action(cx.listener(|_, _: &editor::Escape, _, cx| cx.emit(FindEvent::Close)))
            .child(top)
            .child(row)
            .child(div().h(relative(0.36)).flex_none().py(px(5.)).child(if self.hits.is_empty() {
                empty(if self.took.is_some() { "Nothing found" } else { "Search every file in the project, including unsaved changes." }, cx).into_any_element()
            } else {
                list.into_any_element()
            }))
            .children(preview)
            .when(self.preview.is_none(), |d| d.child(div().flex_1()))
            .child(footer)
    }
}

// ---------------------------------------------------------------- find in a file

pub struct FindBar {
    editor: Entity<Editor>,
    pub query: Entity<Editor>,
    replace: Entity<Editor>,
    pub replacing: bool,
    case: bool,
    regex: bool,
    current: usize,
}

pub struct FindBarClosed;
impl EventEmitter<FindBarClosed> for FindBar {}

impl FindBar {
    pub fn new(editor: Entity<Editor>, replacing: bool, window: &mut Window, cx: &mut App) -> Entity<Self> {
        let query = Editor::field("Find", window, cx);
        let replace = Editor::field("Replace with", window, cx);
        let initial = editor.read(cx).selected_text(cx);
        let bar = cx.new(|cx| {
            cx.subscribe(&query, |this: &mut Self, _, event, cx| match event {
                EditorEvent::Changed => this.update_matches(true, cx),
                EditorEvent::Confirm => this.step(true, cx),
                EditorEvent::Cancelled => this.close(cx),
                _ => {}
            })
            .detach();
            cx.subscribe(&replace, |this: &mut Self, _, event, cx| match event {
                EditorEvent::Confirm => this.replace_one(cx),
                EditorEvent::Cancelled => this.close(cx),
                _ => {}
            })
            .detach();
            cx.subscribe(&editor, |this: &mut Self, _, event, cx| {
                if matches!(event, EditorEvent::Changed) {
                    this.update_matches(false, cx);
                }
            })
            .detach();
            Self { editor, query: query.clone(), replace, replacing, case: false, regex: false, current: 0 }
        });
        if !initial.is_empty() && !initial.contains('\n') {
            query.update(cx, |q, cx| q.set_value(&initial, cx));
        }
        bar
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.editor.update(cx, |e, cx| {
            e.matches.clear();
            cx.notify();
        });
        cx.emit(FindBarClosed);
    }

    fn update_matches(&mut self, jump: bool, cx: &mut Context<Self>) {
        let query = TextQuery { pattern: self.query.read(cx).text(cx), regex: self.regex, case_sensitive: self.case, ..Default::default() };
        let regex = (!query.pattern.is_empty()).then(|| phoenix_core::index::build_regex(&query).ok()).flatten();
        let mut current = 0;
        self.editor.update(cx, |e, cx| {
            let text = e.buffer.read(cx).text();
            e.matches = regex.map(|r| r.find_iter(text.as_bytes()).map(|m| m.range()).filter(|r| !r.is_empty()).take(20_000).collect()).unwrap_or_default();
            let from = e.selections.last().map_or(0, |s| s.range().start);
            current = e.matches.iter().position(|m| m.start >= from).unwrap_or(0);
            if jump && let Some(m) = e.matches.get(current).cloned() {
                e.select(vec![Selection { anchor: m.start, head: m.end }], Reveal::Center, cx);
            }
            cx.notify();
        });
        self.current = current;
        cx.notify();
    }

    pub fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let mut current = self.current;
        self.editor.update(cx, |e, cx| {
            if e.matches.is_empty() {
                return;
            }
            let range = e.selections.last().map_or(0..0, |s| s.range());
            current = if forward {
                e.matches.iter().position(|m| m.start >= range.end.max(range.start + 1)).unwrap_or(0)
            } else {
                e.matches.iter().rposition(|m| m.end <= range.start).unwrap_or(e.matches.len() - 1)
            };
            let m = e.matches[current].clone();
            e.select(vec![Selection { anchor: m.start, head: m.end }], Reveal::Center, cx);
        });
        self.current = current;
        cx.notify();
    }

    fn replacement(&self, text: &str, cx: &App) -> String {
        let with = self.replace.read(cx).text(cx);
        if !self.regex {
            return with;
        }
        let query = TextQuery { pattern: self.query.read(cx).text(cx), regex: true, case_sensitive: self.case, ..Default::default() };
        match phoenix_core::index::build_regex(&query) {
            Ok(regex) => String::from_utf8_lossy(&regex.replace(text.as_bytes(), with.as_bytes())).into_owned(),
            Err(_) => with,
        }
    }

    fn replace_one(&mut self, cx: &mut Context<Self>) {
        let editor = self.editor.read(cx);
        let Some(range) = editor.matches.get(self.current).cloned() else { return };
        let with = self.replacement(&editor.buffer.read(cx).text()[range.clone()], cx);
        self.editor.update(cx, |e, cx| {
            let results = e.replace(vec![(range, with)], false, cx);
            if let Some(r) = results.first() {
                e.select(vec![Selection::caret(r.end)], Reveal::Fit, cx);
            }
        });
        self.update_matches(true, cx);
    }

    fn replace_all(&mut self, cx: &mut Context<Self>) {
        let editor = self.editor.read(cx);
        let text = editor.buffer.read(cx).text();
        let edits = editor.matches.iter().map(|r| (r.clone(), self.replacement(&text[r.clone()], cx))).collect();
        self.editor.update(cx, |e, cx| {
            e.replace(edits, false, cx);
            let head = e.head();
            e.select(vec![Selection::caret(head)], Reveal::Fit, cx);
        });
        self.update_matches(false, cx);
    }
}

impl Render for FindBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let total = self.editor.read(cx).matches.len();
        let count = if self.query.read(cx).buffer.read(cx).len() == 0 { String::new() } else if total == 0 { "No matches".into() } else { format!("{} of {total}", self.current + 1) };
        let row = || div().h(px(36.)).px(px(12.)).flex().items_center().gap(px(5.));
        div()
            .flex_none()
            .border_b_1()
            .border_color(theme.border)
            .on_action(cx.listener(|this, _: &editor::Down, _, cx| this.step(true, cx)))
            .on_action(cx.listener(|this, _: &editor::Up, _, cx| this.step(false, cx)))
            .child(
                row()
                    .child(icon("search", theme.muted))
                    .child(div().flex_1().px(px(4.)).child(self.query.clone()))
                    .child(div().text_size(px(12.)).text_color(if total == 0 { theme.error } else { theme.muted }).child(count))
                    .child(toggle("case", "Cc", "Match case", self.case, cx).on_click(cx.listener(|this, _, _, cx| {
                        this.case = !this.case;
                        this.update_matches(true, cx)
                    })))
                    .child(toggle("regex", ".*", "Regular expression", self.regex, cx).on_click(cx.listener(|this, _, _, cx| {
                        this.regex = !this.regex;
                        this.update_matches(true, cx)
                    })))
                    .child(icon_button("previous", "up", "Previous match", cx).on_click(cx.listener(|this, _, _, cx| this.step(false, cx))))
                    .child(icon_button("next", "down", "Next match", cx).on_click(cx.listener(|this, _, _, cx| this.step(true, cx))))
                    .child(icon_button("close", "close", "Close", cx).on_click(cx.listener(|this, _, _, cx| this.close(cx)))),
            )
            .when(self.replacing, |d| {
                d.child(
                    row()
                        .child(div().w(px(16.)))
                        .child(div().flex_1().px(px(4.)).child(self.replace.clone()))
                        .child(button("one", "Replace", false, cx).h(px(25.)).on_click(cx.listener(|this, _, _, cx| this.replace_one(cx))))
                        .child(button("all", "Replace all", false, cx).h(px(25.)).on_click(cx.listener(|this, _, _, cx| this.replace_all(cx)))),
                )
            })
    }
}

// ---------------------------------------------------------------- settings

#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    Appearance,
    Themes,
    Languages,
    Intelligence,
    Plugins,
    Agents,
    Keys,
}

pub struct SettingsView {
    project: Entity<Project>,
    pub page: Page,
    pub focus: FocusHandle,
    busy: Option<String>,
    editing: Option<ThemeEdit>,
    address: Option<Entity<Editor>>,
    note: Option<String>,
    find_key: Entity<Editor>,
    /// The command whose next keys are being listened for.
    recording: Option<(&'static str, Subscription)>,
}

/// A theme being changed, with one field per colour.
struct ThemeEdit {
    theme: crate::theme::Theme,
    fields: Vec<(&'static str, String, String, Entity<Editor>)>,
    _subscriptions: Vec<Subscription>,
}

pub enum SettingsEvent {
    Close,
    Edit(PathBuf),
    /// A program to install, and which version if not the newest.
    Install(pack::Tool, Option<String>),
    Versions(pack::Tool),
}
impl EventEmitter<SettingsEvent> for SettingsView {}

impl SettingsView {
    pub fn new(project: Entity<Project>, page: Page, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let find_key = Editor::field("Find a command", window, cx);
        cx.subscribe(&find_key, |_, _, event, cx| match event {
            EditorEvent::Changed => cx.notify(),
            EditorEvent::Cancelled => cx.emit(SettingsEvent::Close),
            _ => {}
        })
        .detach();
        Self { project, page, focus: cx.focus_handle(), busy: None, editing: None, address: None, note: None, find_key, recording: None }
    }

    fn choice(&self, id: &'static str, options: &[(&'static str, &'static str)], value: &str, cx: &mut Context<Self>, set: fn(&mut Settings, String)) -> Div {
        let theme = Theme::of(cx).clone();
        div().flex().p(px(2.)).gap(px(2.)).rounded(px(8.)).bg(theme.hover).children(options.iter().enumerate().map(|(i, (key, label))| {
            let on = *key == value;
            let key = key.to_string();
            div()
                .id((id, i))
                .px(px(11.))
                .h(px(25.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(12.5))
                .text_color(if on { theme.text } else { theme.muted })
                .when(on, |d| d.bg(theme.popup).shadow_sm())
                .child(*label)
                .on_click(cx.listener(move |_, _, window, cx| {
                    let key = key.clone();
                    Settings::change(cx, |s| set(s, key));
                    crate::settings::apply_theme(window, cx);
                }))
        }))
    }

    fn setting(&self, title: &str, note: &str, control: impl IntoElement, cx: &App) -> Div {
        let theme = Theme::of(cx);
        div()
            .py(px(11.))
            .flex()
            .items_center()
            .gap(px(20.))
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(div().text_size(px(13.)).child(title.to_string()))
                    .when(!note.is_empty(), |d| d.child(div().pt(px(2.)).text_size(px(12.)).text_color(theme.muted).child(note.to_string()))),
            )
            .child(control)
    }

    fn stepper(&self, id: &'static str, value: String, cx: &mut Context<Self>, change: fn(&mut Settings, f32)) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(icon_button((id, 0usize), "minus", "Less", cx).on_click(cx.listener(move |_, _, _, cx| {
                Settings::change(cx, |s| change(s, -1.));
                cx.refresh_windows();
            })))
            .child(div().w(px(54.)).text_center().text_size(px(13.)).child(value))
            .child(icon_button((id, 1usize), "plus", "More", cx).on_click(cx.listener(move |_, _, _, cx| {
                Settings::change(cx, |s| change(s, 1.));
                cx.refresh_windows();
            })))
    }

    fn edit_theme(&mut self, mut theme: crate::theme::Theme, window: &mut Window, cx: &mut Context<Self>) {
        let mut subscriptions = Vec::new();
        let fields = theme
            .colors()
            .into_iter()
            .map(|(group, name, label, color)| {
                let field = Editor::field("", window, cx);
                field.update(cx, |f, cx| f.set_value(&crate::theme::write(color), cx));
                let key = name.clone();
                subscriptions.push(cx.subscribe(&field, move |this: &mut Self, field, event, cx| {
                    let (true, Some(edit)) = (matches!(event, editor::EditorEvent::Changed), &mut this.editing) else { return };
                    let Some(color) = crate::theme::parse(&field.read(cx).text(cx)) else { return cx.notify() };
                    edit.theme.set(group, &key, color);
                    if let Err(error) = crate::theme::save(&edit.theme) {
                        log::error!("saving the theme: {error:#}");
                    }
                    // Shown at once, in the whole app.
                    let theme = edit.theme.clone();
                    cx.set_global(theme);
                    cx.refresh_windows();
                }));
                (group, name, label, field)
            })
            .collect();
        cx.set_global(theme.clone());
        cx.refresh_windows();
        self.editing = Some(ThemeEdit { theme, fields, _subscriptions: subscriptions });
        cx.notify();
    }

    fn use_theme(theme: &crate::theme::Theme, window: &Window, cx: &mut App) {
        let (name, dark) = (theme.name.clone(), theme.dark);
        Settings::change(cx, |s| {
            if dark { s.dark_theme = name } else { s.light_theme = name }
            // Choosing a theme shows it, even when the system says otherwise.
            if s.theme != "system" {
                s.theme = if dark { "dark" } else { "light" }.into();
            }
        });
        if Settings::of(cx).theme == "system" && Theme::pick(Settings::of(cx), window.appearance()).dark != dark {
            Settings::change(cx, |s| s.theme = if dark { "dark" } else { "light" }.into());
        }
        crate::settings::apply_theme(window, cx);
    }

    fn themes(&self, cx: &mut Context<Self>) -> Div {
        let theme = Theme::of(cx).clone();
        if let Some(edit) = &self.editing {
            let mut body = div().child(
                div()
                    .pb(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(button("back", "All themes", false, cx).on_click(cx.listener(|this, _, window, cx| {
                        this.editing = None;
                        crate::settings::apply_theme(window, cx);
                    })))
                    .child(div().flex_1().text_size(px(13.)).text_color(theme.muted).child(format!("Changing {}. Every colour applies as you type.", edit.theme.name))),
            );
            for (group, title) in [("colors", "Window"), ("code", "Code"), ("terminal", "Terminal")] {
                let cells = edit.fields.iter().filter(|f| f.0 == group).map(|(_, name, label, field)| {
                    let color = crate::theme::parse(&field.read(cx).text(cx));
                    div()
                        .id(SharedString::from(format!("{group}-{name}")))
                        .w(relative(0.5))
                        .h(px(34.))
                        .pr(px(14.))
                        .flex()
                        .items_center()
                        .gap(px(9.))
                        .child(div().size(px(18.)).flex_none().rounded(px(5.)).border_1().border_color(theme.border).bg(color.unwrap_or(gpui::transparent_black())))
                        .child(div().flex_1().min_w(px(0.)).truncate().text_size(px(12.5)).child(label.clone()))
                        .child(
                            div()
                                .w(px(92.))
                                .h(px(25.))
                                .px(px(7.))
                                .flex()
                                .items_center()
                                .rounded(px(6.))
                                .border_1()
                                .border_color(if color.is_some() { theme.border } else { theme.error })
                                .bg(theme.editor)
                                .child(field.clone()),
                        )
                });
                body = body.child(div().pt(px(12.)).pb(px(4.)).text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(theme.muted).child(title)).child(div().flex().flex_wrap().children(cells.collect::<Vec<_>>()));
            }
            return body;
        }
        let settings = Settings::of(cx).clone();
        let own = crate::theme::custom();
        let count = own.len();
        let list = crate::theme::built_in().into_iter().map(|t| (t, false)).chain(own.into_iter().map(|t| (t, true)));
        let rows = list.enumerate().map(|(i, (mut t, mine))| {
            let chosen = t.name == if t.dark { settings.dark_theme.clone() } else { settings.light_theme.clone() };
            let code = |t: &mut crate::theme::Theme, name: &str| t.colors().into_iter().find(|c| c.0 == "code" && c.1 == name).map(|c| c.3).unwrap_or(t.text);
            let (keyword, string, function, plain) = (code(&mut t, "keyword"), code(&mut t, "string"), code(&mut t, "function"), t.text);
            // A few words of code, drawn in the theme's own colours.
            let sample = div()
                .w(px(190.))
                .h(px(34.))
                .flex_none()
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded(px(7.))
                .border_1()
                .border_color(theme.border)
                .bg(t.editor)
                .font_family(CODE_FONT)
                .text_size(px(11.5))
                .child(div().text_color(keyword).child("func"))
                .child(div().text_color(function).child("open"))
                .child(div().text_color(plain).child("="))
                .child(div().text_color(string).child("\"ok\""))
                .child(div().flex_1())
                .child(div().size(px(9.)).rounded_full().bg(t.accent));
            let (pick, copy, change, drop) = (t.clone(), t.clone(), t.clone(), t.name.clone());
            div()
                .py(px(7.))
                .flex()
                .items_center()
                .gap(px(12.))
                .border_b_1()
                .border_color(theme.border)
                .child(sample)
                .child(div().flex_1().min_w(px(0.)).child(div().truncate().text_size(px(13.)).child(t.name.clone())).child(div().text_size(px(12.)).text_color(theme.muted).child(match (chosen, t.dark) {
                    (true, true) => "In use when dark",
                    (true, false) => "In use when light",
                    (false, true) => "Dark",
                    (false, false) => "Light",
                })))
                .when(mine, |d| {
                    d.child(icon_button(("edit-theme", i), "palette", "Change its colours", cx).on_click(cx.listener(move |this, _, window, cx| {
                        Self::use_theme(&change, window, cx);
                        this.edit_theme(change.clone(), window, cx)
                    })))
                    .child(icon_button(("drop-theme", i), "close", "Delete", cx).on_click(cx.listener(move |_, _, window, cx| {
                        let _ = std::fs::remove_file(crate::theme::path_of(&drop));
                        crate::settings::apply_theme(window, cx);
                        cx.notify();
                    })))
                })
                .child(button(("copy-theme", i), "Customise", false, cx).h(px(25.)).on_click(cx.listener(move |this, _, window, cx| {
                    let mut new = copy.clone();
                    let taken = |name: &str| crate::theme::Theme::named(name).is_some();
                    new.name = (1..).map(|n| if n == 1 { format!("My {}", copy.name.trim_start_matches("Phoenix ").trim_start_matches("My ")) } else { format!("My {} {n}", copy.name.trim_start_matches("My ")) }).find(|n| !taken(n)).unwrap();
                    if let Err(error) = crate::theme::save(&new) {
                        this.note = Some(format!("{error:#}"));
                        return cx.notify();
                    }
                    Self::use_theme(&new, window, cx);
                    this.edit_theme(new, window, cx);
                })))
                .when(!chosen, |d| d.child(button(("use-theme", i), "Use", false, cx).h(px(25.)).on_click(cx.listener(move |_, _, window, cx| Self::use_theme(&pick, window, cx)))))
        });
        let rows: Vec<_> = rows.collect();
        let folder = crate::theme::folder().to_string_lossy().to_string();
        div()
            .child(
                div()
                    .pb(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().flex_1().min_w(px(0.)).text_size(px(12.5)).text_color(theme.muted).child(self.note.clone().unwrap_or_else(|| "One theme for light, one for dark. Themes made for VS Code (.json) and JetBrains (.icls) can be imported.".into())))
                    .child(button("import-theme", "Import\u{2026}", false, cx).on_click(cx.listener(|_, _, window, cx| {
                        let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Import".into()) });
                        cx.spawn_in(window, async move |this, cx| {
                            let Ok(Ok(Some(paths))) = paths.await else { return };
                            let _ = this.update_in(cx, |this, window, cx| {
                                this.note = match crate::theme::import(&paths[0]) {
                                    Ok(t) => {
                                        Self::use_theme(&t, window, cx);
                                        Some(format!("Imported {}", t.name))
                                    }
                                    Err(error) => Some(format!("Could not import it: {error:#}")),
                                };
                                cx.notify();
                            });
                        })
                        .detach();
                    }))),
            )
            .children(rows)
            .when(count > 0, |d| d.child(div().pt(px(10.)).text_size(px(12.)).text_color(theme.faint).child(format!("Your themes are files in {folder}"))))
    }

    /// Runs something that changes the plugins, then shows the result everywhere.
    fn change_plugins(&mut self, work: impl FnOnce() -> anyhow::Result<String> + Send + 'static, cx: &mut Context<Self>) {
        self.note = Some("Working\u{2026}".into());
        let packs = self.project.read(cx).packs.clone();
        let going = self.project.update(cx, |p, cx| p.begin("Setting up plugins", cx));
        let job = cx.background_executor().spawn(async move {
            let _going = going;
            let note = work()?;
            // Languages a plugin brings are installed like any other.
            for (folder, _) in phoenix_core::plugin::enabled() {
                for pack in std::fs::read_dir(folder.join("packs")).into_iter().flatten().flatten() {
                    let id = pack.file_name().to_string_lossy().to_string();
                    if !packs.is_installed(&id) {
                        packs.install_from(&pack.path())?;
                    }
                }
            }
            anyhow::Ok(note)
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                this.note = Some(result.unwrap_or_else(|e| format!("{e:#}")));
                if let Some(plugins) = this.project.read(cx).plugins.clone() {
                    plugins.update(cx, |p, cx| p.reload(cx));
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn plugins(&self, cx: &mut Context<Self>) -> Div {
        use phoenix_core::plugin;
        let theme = Theme::of(cx).clone();
        let rows = plugin::installed().into_iter().enumerate().map(|(i, (entry, manifest))| {
            let (path, on) = (entry.path.clone(), entry.enabled);
            let (name, about, adds, id) = match &manifest {
                Ok(m) => {
                    let mut adds = Vec::new();
                    let count = |n: usize, one: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") };
                    if !m.actions.is_empty() { adds.push(count(m.actions.len(), "command")) }
                    if !m.panels.is_empty() { adds.push(count(m.panels.len(), "window")) }
                    if !m.snippets.is_empty() { adds.push(count(m.snippets.len(), "snippet")) }
                    if path.join("themes").is_dir() { adds.push("themes".into()) }
                    if path.join("packs").is_dir() { adds.push("languages".into()) }
                    // Said plainly, because it is a program with the user's own rights.
                    if !m.command.is_empty() && plugin::inside(&path).is_none() { adds.push(format!("runs {}", m.command.join(" "))) }
                    (format!("{}  {}", m.name, m.version).trim_end().to_string(), m.description.clone(), adds.join(", "), m.id.clone())
                }
                Err(error) => (path.file_name().unwrap_or_default().to_string_lossy().to_string(), format!("{error:#}"), String::new(), String::new()),
            };
            let bad = manifest.is_err();
            let (toggle, drop, open) = (path.clone(), path.clone(), path.join("plugin.toml"));
            let log = id.clone();
            div()
                .py(px(9.))
                .flex()
                .items_center()
                .gap(px(11.))
                .border_b_1()
                .border_color(theme.border)
                .child(checkbox(("plugin-on", i), on && !bad, cx).on_click(cx.listener(move |this, _, _, cx| {
                    let path = toggle.clone();
                    this.change_plugins(move || plugin::set_enabled(&path, !on).map(|_| String::new()), cx)
                })))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(div().text_size(px(13.)).child(name))
                        .when(!about.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(if bad { theme.error } else { theme.muted }).child(about)))
                        .when(!adds.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(theme.faint).child(adds))),
                )
                .when(!id.is_empty(), |d| {
                    d.child(icon_button(("plugin-log", i), "terminal", "Show its last error output", cx).on_click(cx.listener(move |this, _, _, cx| {
                        let text = plugin::Running::log(&log);
                        this.note = Some(if text.trim().is_empty() { "It has not written any errors.".into() } else { text.lines().rev().take(12).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n") });
                        cx.notify();
                    })))
                })
                .when(plugin::inside(&entry.path).is_none(), |d| d.child(icon_button(("plugin-open", i), "file", "Open plugin.toml", cx).on_click(cx.listener(move |_, _, _, cx| cx.emit(SettingsEvent::Edit(open.clone()))))))
                .child(icon_button(("plugin-drop", i), "close", "Remove", cx).on_click(cx.listener(move |this, _, _, cx| {
                    let path = drop.clone();
                    this.change_plugins(move || plugin::remove(&path).map(|_| "Removed".to_string()), cx)
                })))
        });
        let rows: Vec<_> = rows.collect();
        let offered: Vec<_> = plugin::offered().into_iter().enumerate().map(|(i, (path, m))| {
            div()
                .py(px(9.))
                .flex()
                .items_center()
                .gap(px(14.))
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(div().text_size(px(13.)).child(m.name))
                        .child(div().text_size(px(12.)).text_color(theme.muted).child(m.description)),
                )
                .child(button(("offer", i), "Add", false, cx).on_click(cx.listener(move |this, _, _, cx| {
                    let path = path.clone();
                    this.change_plugins(move || plugin::add(&path).map(|m| format!("{} is on", m.name)), cx)
                })))
        }).collect();
        let title = |text: &str| div().pt(px(14.)).pb(px(3.)).text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(theme.muted).child(text.to_string());
        let headed = !rows.is_empty();
        div()
            .child(div().text_size(px(12.5)).line_height(px(18.)).text_color(theme.muted).child("Plugins from elsewhere run with your own rights, like anything you start from a terminal. Add only what you trust."))
            .child(
                div()
                    .py(px(10.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(button("add-folder", "Add a folder\u{2026}", false, cx).on_click(cx.listener(|_, _, window, cx| {
                        let paths = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Add".into()) });
                        cx.spawn_in(window, async move |this, cx| {
                            let Ok(Ok(Some(paths))) = paths.await else { return };
                            let _ = this.update(cx, |this, cx| this.change_plugins(move || plugin::add(&paths[0]).map(|m| format!("Added {}", m.name)), cx));
                        })
                        .detach();
                    })))
                    .child(button("add-git", "Add from Git\u{2026}", false, cx).on_click(cx.listener(|this, _, window, cx| this.ask_address("https://github.com/someone/plugin.git", |this, text, cx| this.change_plugins(move || plugin::add_from_git(&text).map(|m| format!("Added {}", m.name)), cx), window, cx))))
                    .child(button("new-plugin", "New plugin\u{2026}", false, cx).on_click(cx.listener(|this, _, window, cx| this.ask_address("Its name", |this, text, cx| {
                        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join("PhoenixPlugins");
                        let made = std::fs::create_dir_all(&home).map_err(anyhow::Error::from).and_then(|_| plugin::create(&home, &text));
                        match made {
                            Ok(folder) => {
                                let main = folder.join("main.py");
                                this.change_plugins(move || plugin::add(&folder).map(|m| format!("{} is in {}. Change it, then press Reload.", m.name, folder.display())), cx);
                                if let Some(folder) = main.parent().map(PathBuf::from) { cx.defer(move |cx| crate::shell::go_to(folder, false, Vec::new(), cx)) }
                            }
                            Err(error) => this.note = Some(format!("{error:#}")),
                        }
                        cx.notify();
                    }, window, cx))))
                    .child(div().flex_1())
                    .child(button("reload-plugins", "Reload", false, cx).on_click(cx.listener(|this, _, _, cx| this.change_plugins(|| Ok("Reloaded".into()), cx)))),
            )
            .children(self.address.clone().map(|field| div().mb(px(10.)).h(px(30.)).px(px(9.)).flex().items_center().rounded(px(7.)).border_1().border_color(theme.accent).bg(theme.editor).child(field)))
            .children(self.note.clone().filter(|n| !n.is_empty()).map(|n| div().pb(px(8.)).text_size(px(12.5)).text_color(theme.accent).children(n.lines().map(|l| div().child(l.to_string())).collect::<Vec<_>>())))
            .when(headed, |d| d.child(title("Added")))
            .children(rows)
            .when(!offered.is_empty(), |d| d.child(title("Come with Phoenix, free")).children(offered))
    }

    fn ask_address(&mut self, hint: &str, act: impl Fn(&mut Self, String, &mut Context<Self>) + 'static, window: &mut Window, cx: &mut Context<Self>) {
        let field = Editor::field(hint.to_string(), window, cx);
        cx.subscribe(&field, move |this: &mut Self, field, event, cx| match event {
            editor::EditorEvent::Confirm => {
                let text = field.read(cx).text(cx).trim().to_string();
                this.address = None;
                if !text.is_empty() {
                    act(this, text, cx);
                }
                cx.notify();
            }
            editor::EditorEvent::Cancelled => {
                this.address = None;
                cx.notify();
            }
            _ => {}
        })
        .detach();
        let focus = field.read(cx).focus.clone();
        window.focus(&focus, cx);
        self.address = Some(field);
        cx.notify();
    }

    fn languages(&self, cx: &mut Context<Self>) -> Div {
        let theme = Theme::of(cx).clone();
        let packs = self.project.read(cx).packs.clone();
        let mut list = pack::catalog();
        for manifest in packs.installed() {
            if !list.iter().any(|(m, _)| m.id == manifest.id) {
                list.push((manifest, PathBuf::new()));
            }
        }
        list.sort_by_key(|(m, _)| (!packs.is_installed(&m.id), m.name.to_lowercase()));
        let known = tools::known_releases();
        let mut mine: Vec<Package> = Vec::new();
        for m in packs.installed() {
            for package in [m.server.as_ref(), m.debugger.as_ref().map(|d| &d.tool)].into_iter().flatten().filter_map(Package::of) {
                if matches!(tools::find(&package.command), Found::Here { .. }) && !mine.contains(&package) {
                    mine.push(package);
                }
            }
        }
        let checking = self.busy.as_deref() == Some("tools");
        let head = div()
            .pb(px(8.))
            .flex()
            .items_center()
            .gap(px(12.))
            .child(div().flex_1().min_w(px(0.)).text_size(px(12.5)).line_height(px(18.)).text_color(theme.muted).child(
                self.note.clone().unwrap_or_else(|| "Servers and debuggers are separate programs. Phoenix downloads nothing and checks for nothing until you ask.".into()),
            ))
            .when(!mine.is_empty(), |d| {
                d.child(button("check", if checking { "Checking…" } else { "Check for updates" }, false, cx).on_click(cx.listener(move |this, _, _, cx| {
                    let mine = mine.clone();
                    this.busy = Some("tools".into());
                    cx.spawn(async move |this, cx| {
                        let (found, problems) = cx.background_executor().spawn(async move {
                            let problems = tools::check(&mine);
                            let known = tools::known_releases();
                            let newer = |p: &&Package| matches!((tools::find(&p.command), known.get(&p.command)), (Found::Here { version, .. }, Some(new)) if tools::is_newer(new, &version));
                            (mine.iter().filter(newer).count(), problems)
                        }).await;
                        let _ = this.update(cx, |this, cx| {
                            this.busy = None;
                            this.note = Some(match (problems.is_empty(), found) {
                                (false, _) => problems.join("\n"),
                                (true, 0) => "Everything Phoenix installed is up to date.".into(),
                                (true, 1) => "One update is available.".into(),
                                (true, n) => format!("{n} updates are available."),
                            });
                            cx.notify();
                        });
                    })
                    .detach();
                    cx.notify();
                })))
            });
        div().flex().flex_col().child(head).children(list.into_iter().enumerate().map(|(i, (m, dir))| {
            let on = packs.is_installed(&m.id);
            let mut programs: Vec<(&'static str, pack::Tool)> = Vec::new();
            if on {
                programs.extend(m.server.clone().map(|t| ("completion and problems", t)));
                programs.extend(m.debugger.clone().map(|d| ("debugging", d.tool)));
            }
            let note = match (on, &m.server, &m.debugger) {
                (_, Some(_), Some(_)) => "Colours, structure, symbols, completion and debugging",
                (_, Some(_), None) => "Colours, structure, symbols and completion",
                _ => "Colours, structure and symbols",
            };
            let id = m.id.clone();
            let busy = self.busy.as_deref() == Some(&m.id);
            let row = div()
                .flex()
                .items_center()
                .gap(px(11.))
                .child(file_badge(Some(&m), cx).into_any_element())
                .child(div().flex_1().min_w(px(0.)).child(div().text_size(px(13.)).child(m.name.clone())).when(programs.is_empty(), |d| d.child(div().truncate().text_size(px(12.)).text_color(theme.muted).child(note))))
                .child(button(("pack", i), if busy { "Working…" } else if on { "Remove" } else { "Add" }, !on, cx).h(px(25.)).on_click(cx.listener(move |this, _, _, cx| {
                    let (packs, id, dir) = (this.project.read(cx).packs.clone(), id.clone(), dir.clone());
                    this.busy = Some(id.clone());
                    let project = this.project.clone();
                    cx.spawn(async move |this, cx| {
                        let result = cx.background_executor().spawn(async move { if on { packs.uninstall(&id) } else { packs.install_from(&dir) } }).await;
                        if let Err(error) = result {
                            log::error!("pack: {error:#}");
                        }
                        project.update(cx, |p, cx| p.packs_changed(cx));
                        let _ = this.update(cx, |this, cx| {
                            this.busy = None;
                            cx.notify();
                        });
                    })
                    .detach();
                    cx.notify();
                })));
            div()
                .py(px(8.))
                .border_b_1()
                .border_color(theme.border)
                .child(row)
                .children(programs.into_iter().enumerate().map(|(k, (what, program))| self.program_row(i * 4 + k, what, program, &known, cx)).collect::<Vec<_>>())
        }))
    }

    /// One server or debugger: where it comes from, and what can be done about it.
    fn program_row(&self, i: usize, what: &'static str, program: pack::Tool, known: &std::collections::BTreeMap<String, String>, cx: &mut Context<Self>) -> Div {
        let theme = Theme::of(cx).clone();
        let command = program.command.clone();
        let ours = Package::of(&program).is_some();
        let small = |id: &'static str, label: String, primary: bool, cx: &mut Context<Self>| button((id, i), label, primary, cx).h(px(23.)).px(px(9.)).text_size(px(12.));
        let install = |id: &'static str, label: String, version: Option<String>, primary: bool, cx: &mut Context<Self>| {
            let program = program.clone();
            small(id, label, primary, cx).on_click(cx.listener(move |_, _, _, cx| cx.emit(SettingsEvent::Install(program.clone(), version.clone()))))
        };
        let versions = |cx: &mut Context<Self>| {
            let program = program.clone();
            small("versions", "Versions…".into(), false, cx).on_click(cx.listener(move |_, _, _, cx| cx.emit(SettingsEvent::Versions(program.clone()))))
        };
        let (state, buttons): (String, Vec<Stateful<Div>>) = match tools::find(&command) {
            Found::Here { version, before } => {
                let newer = known.get(&command).filter(|new| tools::is_newer(new, &version)).cloned();
                let mut buttons = Vec::new();
                let kept = newer.is_some() && newer == before;
                if let Some(new) = newer.filter(|_| !kept) {
                    buttons.push(install("update", format!("Update to {new}"), Some(new), true, cx));
                }
                if let Some(before) = before {
                    let command = command.clone();
                    buttons.push(small("back", if kept { format!("Update to {before}") } else { format!("Use {before}") }, kept, cx).on_click(cx.listener(move |this, _, _, cx| {
                        this.note = tools::select(&command, &before).err().map(|e| format!("{e:#}"));
                        this.changed_program(&command, cx);
                    })));
                }
                buttons.push(versions(cx));
                let command = command.clone();
                buttons.push(small("drop", "Remove".into(), false, cx).on_click(cx.listener(move |this, _, _, cx| {
                    this.note = tools::remove(&command).err().map(|e| format!("{e:#}"));
                    this.changed_program(&command, cx);
                })));
                (version, buttons)
            }
            Found::Theirs(path) => (format!("yours, in {}", path.parent().unwrap_or(&path).display()), if ours { vec![versions(cx)] } else { Vec::new() }),
            Found::Missing if ours || program.install.is_some() => (format!("needed for {what}"), vec![install("install", "Install…".into(), None, true, cx)]),
            Found::Missing => (format!("needed for {what}, not on your PATH"), Vec::new()),
        };
        div()
            .pt(px(6.))
            .pl(px(33.))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(12.))
            .child(div().flex_none().font_family(CODE_FONT).child(command))
            .child(div().flex_1().min_w(px(0.)).truncate().text_color(theme.muted).child(state))
            .children(buttons)
    }

    fn changed_program(&mut self, command: &str, cx: &mut Context<Self>) {
        self.project.update(cx, |p, _| {
            p.servers.stop(command);
            p.servers.retry();
        });
        cx.notify();
    }
}

impl SettingsView {
    /// Listens for the next keys and gives them to a command. Escape changes nothing, Backspace takes the shortcut away.
    fn record(&mut self, name: &'static str, cx: &mut Context<Self>) {
        let weak = cx.entity().downgrade();
        let tapped = std::cell::RefCell::new(None::<(String, std::time::Instant)>);
        let subscription = cx.intercept_keystrokes(move |event, _, cx| {
            cx.stop_propagation();
            let mut keys = event.keystroke.unparse(keymap::system());
            if event.keystroke.is_modifier_key() {
                // Shift, Control and the like count when tapped twice.
                let before = tapped.replace(Some((keys.clone(), std::time::Instant::now())));
                if !before.is_some_and(|(key, at)| key == keys && at.elapsed().as_millis() < 700) {
                    return;
                }
                keys = format!("{keys} {keys}");
            }
            let _ = weak.update(cx, |this, cx| {
                this.recording = None;
                match keys.as_str() {
                    "escape" => this.note = None,
                    "backspace" => {
                        Settings::change(cx, |s| { s.keys.insert(name.into(), Vec::new()); });
                        this.note = Some(format!("{name} has no shortcut now."));
                    }
                    _ => {
                        let others = keymap::users_of(&keys, name, cx);
                        Settings::change(cx, |s| { s.keys.insert(name.into(), vec![keys.clone()]); });
                        this.note = (!others.is_empty()).then(|| format!("These keys were for {}, which gave them up.", others.join(" and ")));
                    }
                }
                cx.refresh_windows();
            });
        });
        self.recording = Some((name, subscription));
        self.note = None;
        cx.notify();
    }

    fn shortcuts(&self, cx: &mut Context<Self>) -> Div {
        let theme = Theme::of(cx).clone();
        let settings = Settings::of(cx).clone();
        let query = self.find_key.read(cx).text(cx).trim().to_lowercase();
        let rows = keymap::commands().into_iter().enumerate().filter_map(|(i, (group, name, action))| {
            let keys = shortcuts(&*action, cx);
            // Finds commands by name, and by the keys themselves.
            if !query.is_empty() && !name.to_lowercase().contains(&query) && !group.to_lowercase().contains(&query) && !keys.iter().any(|k| k.to_lowercase().contains(&query)) {
                return None;
            }
            let listening = self.recording.as_ref().is_some_and(|r| r.0 == name);
            let own = settings.keys.contains_key(name);
            let chip = |text: String| div().h(px(23.)).px(px(8.)).flex().flex_none().items_center().rounded(px(6.)).border_1().border_color(if listening { theme.accent } else { theme.border }).font_family(CODE_FONT).text_size(px(12.)).child(text);
            Some(
                div()
                    .py(px(5.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(div().flex_1().min_w(px(0.)).truncate().text_size(px(13.)).child(name))
                    .child(div().flex_none().text_size(px(12.)).text_color(theme.muted).child(group))
                    .when(own, |d| {
                        d.child(icon_button(("key-reset", i), "rollback", "Back to the usual keys", cx).size(px(22.)).on_click(cx.listener(move |this, _, _, cx| {
                            Settings::change(cx, |s| { s.keys.remove(name); });
                            this.note = None;
                            cx.refresh_windows();
                        })))
                    })
                    .child(
                        div().id(("key", i)).w(px(190.)).flex().justify_end().gap(px(5.)).cursor_pointer().tooltip(|_, cx| tooltip("Click, then press the new keys".into(), cx)).on_click(cx.listener(move |this, _, _, cx| this.record(name, cx))).map(|d| match (listening, keys.is_empty()) {
                            (true, _) => d.child(chip("Press the keys…".into()).text_color(theme.accent)),
                            (false, true) => d.child(chip("Add".into()).text_color(theme.faint)),
                            _ => d.children(keys.into_iter().take(2).map(chip)),
                        }),
                    ),
            )
        });
        let rows: Vec<_> = rows.collect();
        div()
            .child(self.setting("Start from", "A set of shortcuts to begin with. Your own changes stay on top.", self.choice("keymap", &[("Phoenix", "Phoenix"), ("VS Code", "VS Code")], &settings.keymap, cx, |s, v| s.keymap = v.into()), cx))
            .child(self.setting(&format!("Numbers while {} is held", keymap::HOLD), &format!("Tools on the left show a number, and the digit opens them. Add {} for the title bar, {} for the right side.", keymap::HOLD_BAR, keymap::HOLD_RIGHT), self.choice("hold", &[("on", "On"), ("off", "Off")], if settings.hold_hints { "on" } else { "off" }, cx, |s, v| s.hold_hints = v == "on"), cx))
            .child(div().my(px(8.)).h(px(30.)).px(px(9.)).flex().items_center().gap(px(7.)).rounded(px(7.)).border_1().border_color(theme.border).bg(theme.editor).child(small_icon("search", theme.muted)).child(div().flex_1().child(self.find_key.clone())))
            .child(div().pb(px(6.)).text_size(px(12.)).text_color(if self.note.is_some() { theme.accent } else { theme.muted }).child(match (&self.recording, &self.note) {
                (Some(_), _) => "Escape leaves it as it is. Backspace takes the shortcut away.".to_string(),
                (None, Some(note)) => note.clone(),
                _ => "Click a shortcut to change it.".to_string(),
            }))
            .children(rows)
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let settings = Settings::of(cx).clone();
        let pages = [
            (Page::Appearance, "moon", "Appearance"),
            (Page::Themes, "palette", "Themes"),
            (Page::Languages, "package", "Languages"),
            (Page::Intelligence, "gauge", "Performance"),
            (Page::Plugins, "plug", "Plugins"),
            (Page::Agents, "agent", "Agents"),
            (Page::Keys, "keyboard", "Shortcuts"),
        ];
        let side = div().w(px(190.)).flex_none().h_full().p(px(10.)).border_r_1().border_color(theme.border).children(pages.into_iter().enumerate().map(|(i, (page, glyph, name))| {
            let on = page == self.page;
            div()
                .id(("page", i))
                .h(px(30.))
                .px(px(9.))
                .flex()
                .items_center()
                .gap(px(9.))
                .rounded(px(7.))
                .cursor_pointer()
                .text_size(px(13.))
                .when(on, |d| d.bg(theme.selected))
                .when(!on, |d| d.hover(|s| s.bg(theme.hover)))
                .child(icon(glyph, if on { theme.accent } else { theme.muted }))
                .child(name)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.page = page;
                    cx.notify();
                }))
        }));
        let (title, body) = match self.page {
            Page::Appearance => (
                "Appearance",
                div()
                    .child(self.setting("Light or dark", "", self.choice("theme", &[("system", "System"), ("light", "Light"), ("dark", "Dark")], &settings.theme, cx, |s, v| s.theme = v), cx))
                    .child(self.setting("Open projects in", "", self.choice("projects", &[("tabs", "Tabs"), ("windows", "Windows")], &settings.projects_in, cx, |s, v| s.projects_in = v), cx))
                    .child(self.setting("Editor font size", "", self.stepper("font", format!("{} px", settings.font_size), cx, |s, d| s.font_size = (s.font_size + d).clamp(9., 28.)), cx))
                    .child(self.setting("Line spacing", "", self.stepper("line", format!("{:.1}", settings.line_height), cx, |s, d| s.line_height = ((s.line_height * 10. + d).round() / 10.).clamp(1.2, 2.2)), cx)),
            ),
            Page::Themes => ("Themes", self.themes(cx)),
            Page::Languages => ("Languages", self.languages(cx)),
            Page::Intelligence => (
                "Performance",
                div()
                    .child(self.setting(
                        "Language servers",
                        "On demand: reading, searching and navigating use the index alone. A server starts at your first edit, completion or usage search.",
                        self.choice("servers", &[("on-demand", "On demand"), ("always", "Always"), ("off", "Off")], &settings.language_servers, cx, |s, v| s.language_servers = v),
                        cx,
                    ))
                    .child(self.setting(
                        "Stop idle servers after",
                        "They come back by themselves. Applies to projects opened from now on.",
                        self.stepper("idle", format!("{} min", settings.idle_minutes), cx, |s, d| s.idle_minutes = (s.idle_minutes as f32 + d * 5.).clamp(5., 120.) as u64),
                        cx,
                    ))
                    .child(self.setting(
                        "Format when saving",
                        "Uses the language's own formatter, such as gofmt.",
                        self.choice("format", &[("on", "On"), ("off", "Off")], if settings.format_on_save { "on" } else { "off" }, cx, |s, v| s.format_on_save = v == "on"),
                        cx,
                    ))
                    .child(self.setting(
                        "Save by itself",
                        "After a pause in typing, and always when you leave the app. Local History keeps every state for a week.",
                        self.choice("autosave", &[("0", "On leaving"), ("1", "1 s"), ("5", "5 s"), ("15", "15 s")], &settings.autosave_seconds.to_string(), cx, |s, v| s.autosave_seconds = v.parse().unwrap_or(5)),
                        cx,
                    ))
                    .child(self.setting(
                        "Look for updates",
                        "Asks GitHub once a day and opens a window when there is a new version. Nothing is downloaded until you say so.",
                        self.choice("updates", &[("on", "On"), ("off", "Off")], if settings.check_updates { "on" } else { "off" }, cx, |s, v| s.check_updates = v == "on"),
                        cx,
                    ))
                    .child(self.setting(
                        "Complete while typing",
                        "Shows words of the file and names of the project at once, and what the language server knows as soon as it answers.",
                        self.choice("typing", &[("on", "On"), ("off", "Off")], if settings.complete_while_typing { "on" } else { "off" }, cx, |s, v| s.complete_while_typing = v == "on"),
                        cx,
                    ))
                    .child(self.setting(
                        "Suggest the rest of a line",
                        "In grey, from how such lines go on elsewhere in the project. Tab takes it, Alt+Right one word of it. No model, and nothing leaves this computer.",
                        self.choice("ghost", &[("on", "On"), ("off", "Off")], if settings.inline_suggestions { "on" } else { "off" }, cx, |s, v| s.inline_suggestions = v == "on"),
                        cx,
                    ))
                    .child(self.setting(
                        "Parameter hints",
                        "",
                        self.choice("hints", &[("on", "On"), ("off", "Off")], if settings.inlay_hints { "on" } else { "off" }, cx, |s, v| s.inlay_hints = v == "on"),
                        cx,
                    )),
            ),
            Page::Plugins => ("Plugins", self.plugins(cx)),
            Page::Agents => (
                "Agents",
                div()
                    .child(div().pb(px(8.)).text_size(px(12.5)).text_color(theme.muted).child(
                        "Any program that speaks the Agent Client Protocol works here. Add your own under [[agents]] in the settings file, with a name, a command and args.",
                    ))
                    .children(crate::agent::agents(cx).into_iter().map(|a| {
                        let command = format!("{} {}", a.command, a.args.join(" "));
                        self.setting(&a.name, &a.note, div().max_w(px(320.)).truncate().font_family(CODE_FONT).text_size(px(11.5)).text_color(theme.muted).child(command), cx)
                    })),
            ),
            Page::Keys => ("Shortcuts", self.shortcuts(cx)),
        };
        let viewport = window.viewport_size();
        popup(cx)
            .w((viewport.width * 0.7).min(px(820.)))
            .h((viewport.height * 0.76).min(px(620.)))
            .overflow_hidden()
            .track_focus(&self.focus)
            .key_context("Settings")
            .on_action(cx.listener(|_, _: &editor::Escape, _, cx| cx.emit(SettingsEvent::Close)))
            .flex()
            .child(side)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h(px(46.))
                            .flex_none()
                            .pl(px(22.))
                            .pr(px(BUTTONS))
                            .flex()
                            .items_center()
                            .child(div().flex_1().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(title))
                            .child(icon_button("file", "file", "Edit the settings file", cx).on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::Edit(Settings::path()))))),
                    )
                    .child(div().id("settings-body").flex_1().min_h(px(0.)).overflow_y_scroll().px(px(22.)).pb(px(18.)).child(body)),
            )
    }
}

/// The shortcut for a command, as the platform writes it.
/// Every shortcut of a command, the preferred one first.
pub fn shortcuts(action: &dyn Action, cx: &App) -> Vec<String> {
    let os = keymap::system();
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let all: Vec<&KeyBinding> = keymap.bindings_for_action(action).collect();
    // The same keys as macOS reports them are not a second shortcut.
    let twins: Vec<Vec<Keystroke>> = all.iter().filter_map(|b| keymap::typed_form(&keymap::strokes(b))).collect();
    let mut out: Vec<String> = all.into_iter().filter(|b| { let own = keymap::strokes(b); !twins.iter().any(|t| t.len() == own.len() && t.iter().zip(&own).all(|(a, b)| a.key == b.key && a.modifiers == b.modifiers)) }).map(|b| b.keystrokes().iter().map(|k| k.display(os).to_string()).collect::<Vec<_>>().join(" ")).collect();
    out.reverse();
    out.dedup();
    out
}

pub fn shortcut(action: &dyn Action, cx: &App) -> Option<String> {
    let os = keymap::system();
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let binding = keymap.bindings_for_action(action).last()?;
    Some(binding.keystrokes().iter().map(|k| k.display(os).to_string()).collect::<Vec<_>>().join(" "))
}
