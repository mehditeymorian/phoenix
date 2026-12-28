//! Terminal tabs and program output. Emulation is Alacritty's; this draws it and feeds it keys.
use crate::assets::CODE_FONT;
use crate::settings::Settings;
use crate::theme::Theme;
use alacritty_terminal::event::{Event as TermEvent, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point as Cell, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, Term, TermMode, cell::Flags};
use alacritty_terminal::tty;
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor};
use gpui::*;
use std::path::{Path, PathBuf};
use std::sync::Arc;

actions!(terminal, [CopyOutput, PasteInput]);

#[derive(Clone)]
struct Proxy(futures::channel::mpsc::UnboundedSender<TermEvent>);

impl EventListener for Proxy {
    fn send_event(&self, event: TermEvent) {
        let _ = self.0.unbounded_send(event);
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Grid {
    columns: usize,
    lines: usize,
}

impl Dimensions for Grid {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.columns
    }
}

pub enum TerminalEvent {
    /// `file:line` was clicked.
    Open(PathBuf, u32),
    Exited,
}

pub struct Terminal {
    term: Arc<FairMutex<Term<Proxy>>>,
    sender: EventLoopSender,
    /// The terminal device and its shell, to see whether something else has the foreground.
    device: Option<(std::fs::File, u32)>,
    grid: Grid,
    cwd: PathBuf,
    pub title: String,
    /// Exit code, once finished.
    pub exited: Option<i32>,
    pub focus: FocusHandle,
    origin: Point<Pixels>,
    cell: Size<Pixels>,
    selecting: bool,
    scroll_rest: f32,
    _events: Task<()>,
}

impl EventEmitter<TerminalEvent> for Terminal {}

impl Focusable for Terminal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Terminal {
    /// Runs `command` through the login shell, or an interactive shell when None.
    pub fn open(title: String, command: Option<&str>, cwd: &Path, cx: &mut App) -> anyhow::Result<Entity<Self>> {
        let (sender, events) = futures::channel::mpsc::unbounded();
        let grid = Grid { columns: 100, lines: 24 };
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        let args = match command {
            Some(command) => vec!["-lc".to_string(), command.to_string()],
            None => vec!["-l".to_string()],
        };
        let env = [("TERM", "xterm-256color"), ("COLORTERM", "truecolor"), ("TERM_PROGRAM", "Phoenix")]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .chain([("PATH".to_string(), phoenix_core::paths::child_path().to_string_lossy().to_string())])
            .collect();
        let options = tty::Options { shell: Some(tty::Shell::new(shell, args)), working_directory: Some(cwd.to_path_buf()), drain_on_exit: true, env };
        let window = WindowSize { num_lines: 24, num_cols: 100, cell_width: 8, cell_height: 16 };
        let pty = tty::new(&options, window, 0)?;
        let device = pty.file().try_clone().ok().map(|file| (file, pty.child().id()));
        let proxy = Proxy(sender);
        let config = Config { scrolling_history: 10_000, ..Default::default() };
        let term = Arc::new(FairMutex::new(Term::new(config, &grid, proxy.clone())));
        let event_loop = EventLoop::new(term.clone(), proxy, pty, true, false)?;
        let channel = event_loop.channel();
        event_loop.spawn();
        let cwd = cwd.to_path_buf();
        Ok(cx.new(|cx| Self::new(title, term, channel, device, events, grid, cwd, cx)))
    }

    #[allow(clippy::too_many_arguments)]
    fn new(
        title: String,
        term: Arc<FairMutex<Term<Proxy>>>,
        channel: EventLoopSender,
        device: Option<(std::fs::File, u32)>,
        mut events: futures::channel::mpsc::UnboundedReceiver<TermEvent>,
        grid: Grid,
        cwd: PathBuf,
        cx: &mut Context<Self>,
    ) -> Self {
        let task = cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while let Some(first) = events.next().await {
                // Take what has piled up, then draw once.
                let mut batch = vec![first];
                while let Ok(event) = events.try_recv() {
                    batch.push(event);
                }
                let alive = this.update(cx, |this: &mut Self, cx| {
                    for event in batch {
                        this.on_event(event, cx);
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
                cx.background_executor().timer(std::time::Duration::from_millis(8)).await;
            }
        });
        Self {
            term,
            sender: channel,
            device,
            grid,
            cwd,
            title,
            exited: None,
            focus: cx.focus_handle(),
            origin: Point::default(),
            cell: size(px(8.), px(18.)),
            selecting: false,
            scroll_rest: 0.,
            _events: task,
        }
    }

    fn on_event(&mut self, event: TermEvent, cx: &mut Context<Self>) {
        match event {
            TermEvent::PtyWrite(text) => self.write(text.into_bytes()),
            TermEvent::ChildExit(status) => {
                self.exited = Some(status.code().unwrap_or(-1));
                cx.emit(TerminalEvent::Exited);
            }
            TermEvent::ClipboardStore(_, text) => cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(text)),
            _ => {}
        }
    }

    pub fn write(&self, bytes: Vec<u8>) {
        let _ = self.sender.send(Msg::Input(bytes.into()));
    }

    pub fn is_running(&self) -> bool {
        self.exited.is_none()
    }

    /// Whether the shell has started something that has not ended.
    pub fn is_busy(&self) -> bool {
        use std::os::fd::AsRawFd as _;
        // SAFETY: the file is open for as long as this is.
        self.is_running() && self.device.as_ref().is_some_and(|(file, shell)| { let front = unsafe { libc::tcgetpgrp(file.as_raw_fd()) }; front > 0 && front as u32 != *shell })
    }

    /// Asks the program to stop, as Ctrl+C would.
    pub fn interrupt(&self) {
        self.write(vec![3]);
    }

    pub fn close(&self) {
        let _ = self.sender.send(Msg::Shutdown);
    }

    /// Everything still in the scrollback, then the screen.
    pub fn contents(&self) -> String {
        let term = self.term.lock();
        term.bounds_to_string(Cell::new(term.topmost_line(), Column(0)), Cell::new(Line(term.screen_lines() as i32 - 1), term.last_column()))
    }

    fn resize(&mut self, bounds: Bounds<Pixels>, cell: Size<Pixels>) {
        self.origin = bounds.origin;
        self.cell = cell;
        let grid = Grid {
            columns: ((bounds.size.width / cell.width) as usize).max(10),
            lines: ((bounds.size.height / cell.height) as usize).max(3),
        };
        if grid != self.grid {
            self.grid = grid;
            self.term.lock().resize(grid);
            let _ = self.sender.send(Msg::Resize(WindowSize {
                num_lines: grid.lines as u16,
                num_cols: grid.columns as u16,
                cell_width: f32::from(cell.width) as u16,
                cell_height: f32::from(cell.height) as u16,
            }));
        }
    }

    fn cell_at(&self, position: Point<Pixels>) -> (Cell, Side) {
        let x = ((position.x - self.origin.x) / self.cell.width).max(0.);
        let y = ((position.y - self.origin.y) / self.cell.height).max(0.);
        let offset = self.term.lock().grid().display_offset() as i32;
        let column = (x as usize).min(self.grid.columns - 1);
        let line = (y as usize).min(self.grid.lines - 1) as i32 - offset;
        (Cell::new(Line(line), Column(column)), if x.fract() < 0.5 { Side::Left } else { Side::Right })
    }

    /// Finds `path:line` around a cell.
    fn link_at(&self, cell: Cell) -> Option<(PathBuf, u32)> {
        let term = self.term.lock();
        let row = &term.grid()[cell.line];
        let text: Vec<char> = (0..self.grid.columns).map(|c| row[Column(c)].c).collect();
        let part = |c: &char| c.is_alphanumeric() || "/._-+~@:".contains(*c);
        if !part(text.get(cell.column.0)?) {
            return None;
        }
        let start = (0..=cell.column.0).rev().take_while(|i| part(&text[*i])).last()?;
        let word: String = text[start..].iter().take_while(|c| part(c)).collect();
        let mut parts = word.trim_end_matches(':').split(':');
        let path = self.cwd.join(parts.next()?);
        let line = parts.next().and_then(|n| n.parse::<u32>().ok()).unwrap_or(1);
        path.is_file().then(|| (path, line.saturating_sub(1)))
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let m = key.modifiers;
        if m.platform {
            return;
        }
        let app = self.term.lock().mode().contains(TermMode::APP_CURSOR);
        let arrow = |c: char| if app { format!("\x1bO{c}") } else { format!("\x1b[{c}") };
        let text = match key.key.as_str() {
            "enter" => "\r".into(),
            "backspace" if m.alt => "\x1b\x7f".into(),
            "backspace" => "\x7f".into(),
            "tab" if m.shift => "\x1b[Z".into(),
            "tab" => "\t".into(),
            "escape" => "\x1b".into(),
            "left" if m.alt => "\x1bb".into(),
            "right" if m.alt => "\x1bf".into(),
            "up" => arrow('A'),
            "down" => arrow('B'),
            "right" => arrow('C'),
            "left" => arrow('D'),
            "home" => "\x1b[H".into(),
            "end" => "\x1b[F".into(),
            "pageup" => "\x1b[5~".into(),
            "pagedown" => "\x1b[6~".into(),
            "delete" => "\x1b[3~".into(),
            k if m.control && k.len() == 1 => {
                let c = k.as_bytes()[0].to_ascii_lowercase();
                if c.is_ascii_lowercase() || (b'['..=b'_').contains(&c) { ((c & 0x1f) as char).to_string() } else { return }
            }
            _ => match &key.key_char {
                Some(text) if m.alt && text.is_ascii() => format!("\x1b{text}"),
                Some(text) => text.clone(),
                None => return,
            },
        };
        self.term.lock().scroll_display(Scroll::Bottom);
        self.write(text.into_bytes());
        cx.stop_propagation();
        cx.notify();
    }

    fn copy(&mut self, _: &CopyOutput, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.term.lock().selection_to_string() {
            cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(text));
        }
    }

    fn paste(&mut self, _: &PasteInput, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_clipboard(ClipboardKind::Standard).and_then(|i| i.text()) {
            let bracketed = self.term.lock().mode().contains(TermMode::BRACKETED_PASTE);
            let text = text.replace("\r\n", "\r").replace('\n', "\r");
            let text = if bracketed { format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")) } else { text };
            self.write(text.into_bytes());
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.close();
    }
}

impl Render for Terminal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .key_context("Terminal")
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .on_key_down(cx.listener(Self::key))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    let (cell, side) = this.cell_at(event.position);
                    if event.modifiers.secondary(cx)
                        && let Some((path, line)) = this.link_at(cell)
                    {
                        return cx.emit(TerminalEvent::Open(path, line));
                    }
                    let kind = match event.click_count {
                        2 => SelectionType::Semantic,
                        3 => SelectionType::Lines,
                        _ => SelectionType::Simple,
                    };
                    this.term.lock().selection = Some(Selection::new(kind, cell, side));
                    this.selecting = true;
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if this.selecting && event.pressed_button == Some(MouseButton::Left) {
                    let (cell, side) = this.cell_at(event.position);
                    if let Some(selection) = &mut this.term.lock().selection {
                        selection.update(cell, side);
                    }
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _, cx| {
                    this.selecting = false;
                    let empty = this.term.lock().selection.as_ref().is_none_or(|s| s.is_empty());
                    // Stack traces open on a plain click in program output.
                    if empty && event.click_count == 1 {
                        this.term.lock().selection = None;
                        let (cell, _) = this.cell_at(event.position);
                        if let Some((path, line)) = this.link_at(cell).filter(|(_, line)| *line > 0) {
                            cx.emit(TerminalEvent::Open(path, line));
                        }
                    }
                }),
            )
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                this.scroll_rest += f32::from(event.delta.pixel_delta(this.cell.height, size(px(0.), this.cell.height * this.grid.lines as f32)).y) / f32::from(this.cell.height);
                let lines = this.scroll_rest.trunc();
                this.scroll_rest -= lines;
                this.term.lock().scroll_display(Scroll::Delta(lines as i32));
                cx.notify();
            }))
            .child(Screen { terminal: cx.entity() })
    }
}

struct Screen {
    terminal: Entity<Terminal>,
}


impl Element for Screen {
    type RequestLayoutState = ();
    type PrepaintState = Size<Pixels>;

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size = size(relative(1.).into(), relative(1.).into());
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) -> Size<Pixels> {
        let font_size = px(Settings::of(cx).font_size - 0.5);
        let run = TextRun { len: 1, font: font(CODE_FONT), color: gpui::black(), background_color: None, underline: None, strikethrough: None };
        let width = window.text_system().shape_line("0".into(), font_size, &[run], None).width;
        let cell = size(width, (font_size * 1.42).round());
        self.terminal.update(cx, |t, _| t.resize(bounds, cell));
        cell
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), cell: &mut Size<Pixels>, window: &mut Window, cx: &mut App) {
        let theme = Theme::of(cx).clone();
        let font_size = px(Settings::of(cx).font_size - 0.5);
        let focused = self.terminal.read(cx).focus.is_focused(window);
        let term = self.terminal.read(cx).term.clone();
        // Copy the screen out quickly; the reader thread needs the same lock.
        let mut rows: Vec<(String, Vec<TextRun>)> = Vec::new();
        let mut fills: Vec<(Bounds<Pixels>, Hsla)> = Vec::new();
        let cursor;
        {
            let term = term.lock();
            let content = term.renderable_content();
            let offset = content.display_offset as i32;
            let selection = content.selection;
            cursor = (content.cursor.shape != CursorShape::Hidden && content.mode.contains(TermMode::SHOW_CURSOR))
                .then_some((content.cursor.point.column.0, content.cursor.point.line.0 + offset));
            rows.resize_with(term.screen_lines(), Default::default);
            for item in content.display_iter {
                let line = (item.point.line.0 + offset) as usize;
                let flags = item.cell.flags;
                if flags.contains(Flags::WIDE_CHAR_SPACER) || line >= rows.len() {
                    continue;
                }
                let (mut fg, mut bg) = (color(item.cell.fg, &theme, true), color(item.cell.bg, &theme, false));
                if flags.contains(Flags::INVERSE) {
                    (fg, bg) = (bg, fg);
                    if bg == theme.panel {
                        bg = theme.text;
                    }
                }
                if flags.contains(Flags::DIM) {
                    fg = fg.opacity(0.65);
                }
                let at = Bounds::new(point(bounds.left() + cell.width * item.point.column.0 as f32, bounds.top() + cell.height * line as f32), *cell);
                if bg != theme.panel {
                    fills.push((at, bg));
                }
                if selection.is_some_and(|s| s.contains(item.point)) {
                    fills.push((at, theme.selection));
                }
                let (text, runs) = &mut rows[line];
                let c = if item.cell.c == '\t' { ' ' } else { item.cell.c };
                let bold = flags.contains(Flags::BOLD);
                let weight = if bold { FontWeight::BOLD } else { FontWeight::NORMAL };
                let underline = flags.intersects(Flags::ALL_UNDERLINES).then_some(UnderlineStyle { color: Some(fg), thickness: px(1.), wavy: false });
                text.push(c);
                match runs.last_mut() {
                    Some(run) if run.color == fg && run.font.weight == weight && run.underline == underline => run.len += c.len_utf8(),
                    _ => runs.push(TextRun { len: c.len_utf8(), font: Font { weight, ..font(CODE_FONT) }, color: fg, background_color: None, underline, strikethrough: None }),
                }
            }
        }
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for (at, color) in fills {
                window.paint_quad(fill(at, color));
            }
            for (i, (text, runs)) in rows.into_iter().enumerate() {
                if text.trim().is_empty() {
                    continue;
                }
                let shaped = window.text_system().shape_line(text.into(), font_size, &runs, Some(cell.width));
                let _ = shaped.paint(point(bounds.left(), bounds.top() + cell.height * i as f32), cell.height, TextAlign::Left, None, window, cx);
            }
            if let Some((column, line)) = cursor
                && line >= 0
            {
                let at = Bounds::new(point(bounds.left() + cell.width * column as f32, bounds.top() + cell.height * line as f32), *cell);
                if focused {
                    window.paint_quad(fill(at, theme.accent.opacity(0.55)));
                } else {
                    window.paint_quad(outline(at, theme.faint, BorderStyle::Solid));
                }
            }
        });
    }
}

fn color(value: Color, theme: &Theme, foreground: bool) -> Hsla {
    let indexed = |i: u8| -> Hsla {
        match i {
            0..=15 => theme.ansi[i as usize],
            16..=231 => {
                let i = i - 16;
                let level = |v: u8| if v == 0 { 0 } else { 55 + v as u32 * 40 };
                rgb(level(i / 36) << 16 | level(i / 6 % 6) << 8 | level(i % 6)).into()
            }
            _ => {
                let v = 8 + (i as u32 - 232) * 10;
                rgb(v << 16 | v << 8 | v).into()
            }
        }
    };
    match value {
        Color::Named(NamedColor::Foreground | NamedColor::BrightForeground) => theme.text,
        Color::Named(NamedColor::Background) => theme.panel,
        Color::Named(name) if (name as usize) < 16 => theme.ansi[name as usize],
        Color::Named(_) => if foreground { theme.text } else { theme.panel },
        Color::Indexed(i) => indexed(i),
        Color::Spec(c) => rgb((c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32).into(),
    }
}
