//! Vim Keys in the editor. The engine is `phoenix_plugins::vim`; here it gets keys and its answers are carried out.
use crate::buffer::Selection;
use crate::editor::{Editor, Mode, Reveal};
use gpui::*;
use phoenix_plugins::vim::{self, Host, Step, View, Vim};

/// One Vim for the whole app: registers, macros and the last search are the same in every file.
#[derive(Default)]
struct Shared {
    vim: Vim,
    /// The editor the last key went to.
    owner: Option<EntityId>,
}
impl Global for Shared {}

/// Reads the mappings again. IdeaVim's file first, since it is meant for an IDE.
pub fn load(cx: &mut App) {
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let own = phoenix_core::paths::config_dir().join("vimrc");
    let text = [own, home.join(".ideavimrc"), home.join(".vimrc")].iter().find_map(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    cx.default_global::<Shared>().vim.read_rc(&text);
}

pub fn is_on(cx: &App) -> bool {
    crate::plugins::has("vim", cx)
}

/// The block to draw in place of the caret, if it is one.
pub fn block(editor: &Editor, id: EntityId, cx: &App) -> Option<usize> {
    if editor.mode != Mode::Code || !is_on(cx) {
        return None;
    }
    let shared = cx.try_global::<Shared>();
    match shared.filter(|s| s.owner == Some(id)) {
        Some(s) if s.vim.mode == vim::Mode::Insert => None,
        Some(s) if s.vim.is_visual() => Some(s.vim.at),
        // Before the first key every editor is in normal mode.
        _ => Some(editor.head()),
    }
}

pub fn status(editor: &Editor, id: EntityId, cx: &App) -> Option<String> {
    (editor.mode == Mode::Code && is_on(cx)).then(|| cx.try_global::<Shared>().filter(|s| s.owner == Some(id)).map_or("NORMAL".into(), |s| s.vim.status()))
}

/// The key as Vim writes it, or None for shortcuts that are not Vim's.
fn name(key: &Keystroke) -> Option<String> {
    let m = &key.modifiers;
    if m.platform || m.alt || m.function {
        return None;
    }
    if m.control {
        return (!m.shift && key.key.chars().count() == 1).then(|| format!("<C-{}>", key.key));
    }
    Some(match key.key.as_str() {
        "escape" => "<Esc>".into(),
        "enter" => "<CR>".into(),
        "backspace" => "<BS>".into(),
        "delete" => "<Del>".into(),
        "tab" => "<Tab>".into(),
        "space" => " ".into(),
        "up" | "down" | "left" | "right" | "home" | "end" if !m.shift => format!("<{}{}>", key.key[..1].to_uppercase(), &key.key[1..]),
        one if one.chars().count() == 1 => {
            let typed = key.key_char.as_deref().filter(|c| c.chars().count() == 1);
            let latin = one.is_ascii();
            match typed {
                // Commands are Latin letters also while another alphabet is typed.
                Some(c) if !c.is_ascii() && latin => if m.shift { one.to_uppercase() } else { one.to_string() },
                Some(c) => c.to_string(),
                None => if m.shift { one.to_uppercase() } else { one.to_string() },
            }
        }
        _ => return None,
    })
}

impl Editor {
    /// Gives a key to Vim. False leaves it to everyone else.
    pub fn vim_key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let id = cx.entity_id();
        let mut shared = std::mem::take(cx.default_global::<Shared>());
        if shared.owner != Some(id) {
            shared.owner = Some(id);
            shared.vim.enter(id.as_u64());
        }
        let inserting = shared.vim.mode == vim::Mode::Insert;
        let mut wanted = name(key);
        if inserting && !matches!(wanted.as_deref(), Some("<Esc>" | "<C-[>" | "<C-w>" | "<C-u>")) {
            // Typed text belongs to the editor; mappings such as jk look at it as it was typed.
            wanted = wanted.filter(|k| shared.vim.ends_mapping(k));
        }
        let Some(wanted) = wanted else {
            *cx.global_mut::<Shared>() = shared;
            return false;
        };
        let text = self.buffer.update(cx, |b, _| b.snapshot());
        let primary = self.selections.last().copied().unwrap_or(Selection::caret(0));
        let (first, rows) = self.layout.as_ref().map_or((0, 40), |l| (self.line_at((self.scroll.y / f32::from(l.line_height)) as usize) as usize, l.rows_visible));
        let indent = self.indent_unit(cx);
        let clipboard = || cx.read_clipboard(ClipboardKind::Standard).and_then(|c| c.text()).unwrap_or_default();
        let step = shared.vim.key(&wanted, View { text: &text, anchor: primary.anchor, head: primary.head, first, rows, clipboard: &clipboard, indent: &indent });
        *cx.global_mut::<Shared>() = shared;
        let Some(step) = step else { return false };
        self.completion = None;
        self.carry_out(step, window, cx);
        true
    }

    fn carry_out(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((range, text)) = step.edit {
            if self.buffer.read(cx).read_only {
                return;
            }
            self.replace(vec![(range, text)], false, cx);
        }
        self.select(vec![Selection { anchor: step.anchor, head: step.head }], Reveal::Fit, cx);
        for host in step.host {
            match host {
                Host::Undo | Host::Redo => {
                    if host == Host::Undo { self.undo_edit(&crate::editor::Undo, window, cx) } else { self.redo_edit(&crate::editor::Redo, window, cx) }
                    // What came back is not selected, or the next key would work on it.
                    let at = self.selections.last().map_or(0, |s| s.range().start);
                    self.select(vec![Selection::caret(at)], Reveal::Fit, cx);
                }
                Host::Scroll(place) => {
                    if let Some(layout) = &self.layout {
                        let (height, rows) = (f32::from(layout.line_height), layout.rows_visible as f32);
                        let row = self.row_of(self.position(cx).line) as f32;
                        let above = match place { 't' => 1., 'b' => rows - 3., _ => rows / 2. - 0.5 };
                        self.scroll.y = ((row - above) * height).max(0.);
                        self.reveal = None;
                    }
                }
                Host::ScrollBy(lines) => {
                    if let Some(layout) = &self.layout {
                        self.scroll.y = (self.scroll.y + lines as f32 * f32::from(layout.line_height)).max(0.);
                    }
                }
                Host::Copy(text) => {
                    crate::workspace::places::Clips::add(&text, cx);
                    cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(text));
                }
                Host::Marked(all) => self.matches = all,
                Host::Comment(range) => {
                    let keep = self.selections.clone();
                    self.selections = vec![Selection { anchor: range.start, head: range.end }];
                    self.toggle_comment(&crate::editor::ToggleComment, window, cx);
                    let len = self.buffer.read(cx).len();
                    let at = keep.last().map_or(0, |s| s.head).min(len);
                    let text = self.buffer.read(cx).text();
                    let at = (0..=at).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0);
                    self.select(vec![Selection::caret(at)], Reveal::Fit, cx);
                }
                Host::Command(name) => {
                    let found = crate::keymap::commands().into_iter().find(|c| c.1.eq_ignore_ascii_case(crate::keymap::current_name(&name)));
                    match found {
                        Some((_, _, action)) => window.dispatch_action(action, cx),
                        None => cx.emit(crate::editor::EditorEvent::Say(format!("Phoenix has no command called {name}"))),
                    }
                }
                Host::Open(path) => cx.emit(crate::editor::EditorEvent::Open(path)),
                Host::Save => window.dispatch_action(Box::new(crate::keymap::Save), cx),
                Host::Close => window.dispatch_action(Box::new(crate::keymap::CloseTab), cx),
                Host::Say(text) => cx.emit(crate::editor::EditorEvent::Say(text)),
            }
        }
        cx.notify();
    }
}
