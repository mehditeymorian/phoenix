//! Vim Keys. The engine knows nothing about windows: it gets the text, the caret and a key, and answers with an edit,
//! a selection and requests for the editor. Typing in insert mode stays with the editor, so completion works.
mod ex;
mod motion;
use motion::{Kind, Motion};
use std::collections::BTreeMap;
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Mode {
    #[default]
    Normal,
    Insert,
    Visual,
    /// Whole lines.
    Lines,
}

/// What the editor looks like when a key arrives.
#[derive(Clone, Copy)]
pub struct View<'a> {
    pub text: &'a str,
    pub anchor: usize,
    pub head: usize,
    /// First visible line and how many fit.
    pub first: usize,
    pub rows: usize,
    /// Asked only when something is copied, cut or pasted.
    pub clipboard: &'a dyn Fn() -> String,
    pub indent: &'a str,
}

/// What only the editor or the window can do.
#[derive(Debug, Clone, PartialEq)]
pub enum Host {
    Undo,
    Redo,
    /// Puts a line of the view at the caret: top, middle or bottom.
    Scroll(char),
    ScrollBy(i64),
    Copy(String),
    /// Occurrences of the search, to be marked.
    Marked(Vec<Range<usize>>),
    /// Comment or uncomment these lines.
    Comment(Range<usize>),
    /// One of Phoenix's own commands, by the name Find Action shows.
    Command(String),
    Open(String),
    Save,
    Close,
    Say(String),
}

#[derive(Debug, Default, PartialEq)]
pub struct Step {
    pub edit: Option<(Range<usize>, String)>,
    pub anchor: usize,
    pub head: usize,
    pub host: Vec<Host>,
}

#[derive(Debug, Clone, PartialEq)]
enum Record {
    Key(String),
    Typed(String),
}

#[derive(Debug, Clone, Default)]
struct Change {
    keys: Vec<String>,
    /// Lines and characters covered, for a change made on a selection.
    span: Option<(Mode, usize, usize)>,
    typed: Option<String>,
}

#[derive(Debug, Clone)]
struct Typing {
    from: usize,
    times: usize,
    /// `o` opens a line for each repetition.
    line: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Stop {
    /// More keys are needed.
    More,
    /// These keys mean nothing here.
    Bad,
}

/// The text while keys work on it.
struct Desk<'a> {
    text: std::borrow::Cow<'a, str>,
    at: usize,
    view: View<'a>,
    host: Vec<Host>,
}

#[derive(Default)]
pub struct Vim {
    pub mode: Mode,
    /// The end of a selection that does not move, and the caret inside it.
    anchor: usize,
    pub at: usize,
    /// What the editor was told to select, to notice when the mouse chose something else.
    told: (usize, usize),
    keys: Vec<String>,
    /// The wanted column for moving up and down.
    column: Option<usize>,
    registers: BTreeMap<char, (String, bool)>,
    /// The clipboard when the unnamed register was filled last.
    clipboard: String,
    marks: BTreeMap<char, usize>,
    found: Option<(char, char)>,
    search: Option<(String, bool)>,
    /// `:`, `/` or `?` and what is typed after it.
    prompt: Option<(char, String)>,
    change: Change,
    typing: Option<Typing>,
    macros: BTreeMap<char, Vec<Record>>,
    recording: Option<(char, Vec<Record>)>,
    last_macro: Option<char>,
    /// (mode letters, keys, what they stand for)
    maps: Vec<(String, Vec<String>, Vec<String>)>,
    depth: usize,
    /// Marks of the files keys do not go to now.
    elsewhere: BTreeMap<u64, BTreeMap<char, usize>>,
    file: u64,
}

/// `<leader>w:w<CR>` as single keys.
pub fn split_keys(text: &str, leader: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '<' && let Some(end) = rest.find('>') && end > 1 && rest[1..end].chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            let name = rest[1..end].to_lowercase();
            out.push(match name.as_str() {
                "leader" => leader.to_string(),
                "cr" | "enter" | "return" => "<CR>".into(),
                "esc" => "<Esc>".into(),
                "bs" => "<BS>".into(),
                "tab" => "<Tab>".into(),
                "space" => " ".into(),
                "bar" => "|".into(),
                "lt" => "<".into(),
                n if n.starts_with("c-") => format!("<C-{}>", &n[2..]),
                n => format!("<{}{}>", n[..1].to_uppercase(), &n[1..]),
            });
            rest = &rest[end + 1..];
        } else {
            out.push(c.to_string());
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

impl Vim {
    /// Reads the mappings of a vimrc. Everything else in it is left alone.
    pub fn read_rc(&mut self, text: &str) {
        self.maps.clear();
        let mut leader = "\\".to_string();
        for line in text.lines().map(str::trim) {
            let mut words = line.splitn(3, char::is_whitespace).filter(|w| !w.is_empty());
            let (Some(first), Some(second)) = (words.next(), words.next()) else { continue };
            let rest = words.next().unwrap_or_default().trim();
            if first == "let" && second == "mapleader" {
                let value = rest.trim_start_matches('=').trim().trim_matches(['"', '\'']);
                leader = if value.starts_with('\\') && value.len() > 1 { split_keys(&value[1..], "").concat() } else { value.to_string() };
            } else if let Some(modes) = match first { "map" | "noremap" => Some("nv"), "nmap" | "nnoremap" => Some("n"), "vmap" | "vnoremap" | "xmap" | "xnoremap" => Some("v"), "imap" | "inoremap" => Some("i"), _ => None }
                && !rest.is_empty()
            {
                let rest = rest.strip_prefix("<silent>").unwrap_or(rest).trim();
                self.maps.push((modes.into(), split_keys(second, &leader), split_keys(rest, &leader)));
            }
        }
    }

    /// Keys go to another file from now on: normal mode, with the marks of that file.
    pub fn enter(&mut self, file: u64) {
        let marks = self.elsewhere.remove(&file).unwrap_or_default();
        self.elsewhere.insert(self.file, std::mem::replace(&mut self.marks, marks));
        self.file = file;
        (self.mode, self.typing, self.prompt, self.told, self.column) = (Mode::Normal, None, None, (0, 0), None);
        self.keys.clear();
    }

    /// Whether this key can finish a mapping of insert mode.
    pub fn ends_mapping(&self, key: &str) -> bool {
        self.maps.iter().any(|m| m.0 == "i" && m.1.last().is_some_and(|k| k == key))
    }

    pub fn is_visual(&self) -> bool {
        matches!(self.mode, Mode::Visual | Mode::Lines)
    }

    /// For the status bar.
    pub fn status(&self) -> String {
        if let Some((mark, text)) = &self.prompt {
            return format!("{mark}{text}▏");
        }
        let mode = match self.mode { Mode::Normal => "NORMAL", Mode::Insert => "INSERT", Mode::Visual => "VISUAL", Mode::Lines => "VISUAL LINE" };
        let recording = self.recording.as_ref().map_or(String::new(), |r| format!("  recording @{}", r.0));
        format!("{mode}{recording}{}{}", if self.keys.is_empty() { "" } else { "  " }, self.keys.concat())
    }

    /// None leaves the key to the editor.
    pub fn key(&mut self, key: &str, view: View) -> Option<Step> {
        let mut desk = Desk { text: view.text.into(), at: view.head.min(view.text.len()), view, host: Vec::new() };
        if self.mode == Mode::Insert {
            if !self.insert_key(key, &mut desk) {
                return None;
            }
            return Some(self.finish(desk, view));
        }
        if self.prompt.is_none() && key.starts_with('<') && key.len() > 1 && !self.wants(key) {
            return None;
        }
        // The mouse or a command may have moved things since the last key.
        if (view.anchor, view.head) != self.told || !self.is_visual() {
            if view.anchor != view.head {
                self.mode = Mode::Visual;
                (self.anchor, desk.at) = if view.anchor < view.head { (view.anchor, desk.before(view.head)) } else { (desk.before(view.anchor), view.head) };
            } else {
                self.mode = Mode::Normal;
            }
        } else {
            desk.at = self.at.min(view.text.len());
        }
        self.press(key, &mut desk);
        Some(self.finish(desk, view))
    }

    /// Named keys this engine has a use for. The rest keep their meaning in Phoenix.
    fn wants(&self, key: &str) -> bool {
        const OWN: [&str; 24] = ["<Esc>", "<CR>", "<BS>", "<Up>", "<Down>", "<Left>", "<Right>", "<Home>", "<End>", "<Del>", "<C-a>", "<C-b>", "<C-d>", "<C-e>", "<C-f>", "<C-i>", "<C-o>", "<C-r>", "<C-u>", "<C-v>", "<C-x>", "<C-y>", "<C-[>", "<C-w>"];
        OWN.contains(&key) || self.maps.iter().any(|m| m.1.iter().any(|k| k == key))
    }

    fn finish(&mut self, desk: Desk, view: View) -> Step {
        self.at = desk.at;
        let edit = match &desk.text {
            std::borrow::Cow::Borrowed(_) => None,
            std::borrow::Cow::Owned(new) if new == view.text => None,
            std::borrow::Cow::Owned(new) => {
                let old = view.text;
                let mut head = old.bytes().zip(new.bytes()).take_while(|(a, b)| a == b).count();
                while !old.is_char_boundary(head) || !new.is_char_boundary(head) { head -= 1 }
                let mut tail = old[head..].bytes().rev().zip(new[head..].bytes().rev()).take_while(|(a, b)| a == b).count();
                while !old.is_char_boundary(old.len() - tail) || !new.is_char_boundary(new.len() - tail) { tail -= 1 }
                Some((head..old.len() - tail, new[head..new.len() - tail].to_string()))
            }
        };
        let (anchor, head) = match self.mode {
            Mode::Visual if self.anchor <= desk.at => (self.anchor, desk.after(desk.at)),
            Mode::Visual => (desk.after(self.anchor), desk.at),
            Mode::Lines => {
                let (from, to) = (self.anchor.min(desk.at), self.anchor.max(desk.at));
                (desk.line_start(from), desk.after(desk.line_end(to)))
            }
            _ => (desk.at, desk.at),
        };
        self.told = (anchor, head);
        Step { edit, anchor, head, host: desk.host }
    }

    // ---------------------------------------------------------------- insert mode

    /// Whether the key was for Vim.
    fn insert_key(&mut self, key: &str, desk: &mut Desk) -> bool {
        // `jk` for Escape: earlier keys are in the text already, and are taken out again.
        let map = self.maps.iter().find(|m| m.0 == "i" && m.1.last().is_some_and(|k| k == key) && desk.text[..desk.at].ends_with(&m.1[..m.1.len() - 1].concat())).cloned();
        if let Some((_, keys, meaning)) = map {
            let typed = keys[..keys.len() - 1].concat();
            desk.replace(desk.at - typed.len()..desk.at, "");
            for key in meaning {
                if self.mode != Mode::Insert {
                    self.press(&key, desk);
                } else if !self.insert_key(&key, desk) && key.chars().count() == 1 {
                    let at = desk.at;
                    desk.replace(at..at, &key);
                }
            }
            return true;
        }
        match key {
            "<Esc>" | "<C-[>" => self.end_insert(desk),
            "<C-w>" => {
                let from = desk.word_back(desk.at, false).max(desk.line_start(desk.at));
                desk.replace(from..desk.at, "");
            }
            "<C-u>" => desk.replace(desk.line_start(desk.at)..desk.at, ""),
            _ => return false,
        }
        true
    }

    fn end_insert(&mut self, desk: &mut Desk) {
        self.mode = Mode::Normal;
        if let Some(typing) = self.typing.take() {
            let typed = desk.text.get(typing.from..desk.at).unwrap_or_default().to_string();
            for _ in 1..typing.times.min(1000) {
                let more = if typing.line { format!("\n{}{typed}", desk.indent_at(desk.at)) } else { typed.clone() };
                desk.replace(desk.at..desk.at, &more);
            }
            if let Some((_, list)) = &mut self.recording && self.depth == 0 {
                list.push(Record::Typed(typed.clone()));
            }
            self.change.typed = Some(typed);
        }
        self.marks.insert('^', desk.at);
        if desk.at > desk.line_start(desk.at) {
            desk.at = desk.before(desk.at);
        }
        self.column = None;
    }

    fn begin_insert(&mut self, desk: &Desk, times: usize, line: bool) {
        self.mode = Mode::Insert;
        self.typing = Some(Typing { from: desk.at, times, line });
    }

    // ---------------------------------------------------------------- the other modes

    fn press(&mut self, key: &str, desk: &mut Desk) {
        if self.mode == Mode::Insert {
            // Only when keys are replayed.
            if !self.insert_key(key, desk) && key.chars().count() == 1 {
                desk.replace(desk.at..desk.at, key);
            }
            return;
        }
        if self.depth == 0 && let Some((_, list)) = &mut self.recording {
            list.push(Record::Key(key.into()));
        }
        if self.prompt.is_some() {
            return self.prompt_key(key, desk);
        }
        self.keys.push(key.into());
        if self.depth == 0 {
            let letter = if self.is_visual() { 'v' } else { 'n' };
            let mut waits = false;
            for (modes, keys, meaning) in &self.maps {
                if modes.contains(letter) && keys.starts_with(&self.keys) {
                    if keys.len() == self.keys.len() {
                        let meaning = meaning.clone();
                        self.keys.clear();
                        self.depth += 1;
                        meaning.iter().for_each(|k| self.press(k, desk));
                        self.depth -= 1;
                        return;
                    }
                    waits = true;
                }
            }
            if waits {
                return;
            }
        }
        if matches!(key, "<Esc>" | "<C-[>") {
            let was_idle = self.keys.len() == 1 && !self.is_visual();
            self.keys.clear();
            self.mode = Mode::Normal;
            if was_idle {
                desk.host.push(Host::Marked(Vec::new()));
            }
            return self.settle(desk);
        }
        let keys = self.keys.clone();
        let from = self.mode;
        let span = self.is_visual().then(|| {
            let (a, b) = (self.anchor.min(desk.at), self.anchor.max(desk.at));
            (from, desk.text[a..b].matches('\n').count(), if desk.text[a..b].contains('\n') { desk.text[desk.line_start(b)..b].chars().count() } else { desk.text[a..b].chars().count() })
        });
        match self.command(&keys, desk) {
            Err(Stop::More) => return,
            Err(Stop::Bad) => {}
            Ok(changed) => {
                if changed {
                    self.change = Change { keys, span, typed: None };
                }
            }
        }
        self.keys.clear();
        self.settle(desk);
    }

    /// Outside insert mode the caret sits on a character, not behind the last one.
    fn settle(&mut self, desk: &mut Desk) {
        desk.at = desk.at.min(desk.text.len());
        if self.mode == Mode::Normal && desk.at > desk.line_start(desk.at) && desk.at == desk.line_end(desk.at) {
            desk.at = desk.before(desk.at);
        }
    }

    fn prompt_key(&mut self, key: &str, desk: &mut Desk) {
        let Some((mark, text)) = &mut self.prompt else { return };
        match key {
            "<CR>" => {
                let (mark, text) = self.prompt.take().unwrap_or_default();
                if mark == ':' {
                    self.ex(text.trim(), desk);
                } else {
                    let text = if text.is_empty() { self.search.as_ref().map_or(String::new(), |s| s.0.clone()) } else { text };
                    self.search = Some((text, mark == '/'));
                    // An operator may be waiting, as in d/word.
                    self.keys.push("<Found>".into());
                    let keys = self.keys.clone();
                    if self.command(&keys, desk) == Ok(true) {
                        self.change = Change { keys, span: None, typed: None };
                    }
                    self.keys.clear();
                    desk.host.push(Host::Marked(self.matches(desk)));
                }
                self.settle(desk);
            }
            "<Esc>" | "<C-[>" => (self.prompt, self.keys) = (None, Vec::new()),
            "<BS>" if text.is_empty() => (self.prompt, self.keys) = (None, Vec::new()),
            "<BS>" => { text.pop(); }
            "<C-u>" => text.clear(),
            k if k.chars().count() == 1 => text.push_str(k),
            _ => { let _ = mark; }
        }
    }

    /// Runs one whole command. Says whether it changed text, and so can be repeated with a dot.
    fn command(&mut self, keys: &[String], desk: &mut Desk) -> Result<bool, Stop> {
        let mut keys = Keys { keys, at: 0 };
        let mut register = None;
        let mut count = keys.count();
        while keys.peek() == Some("\"") {
            keys.next()?;
            register = Some(keys.char()?);
            count = keys.count().or(count);
        }
        let times = count.unwrap_or(1);
        let visual = self.is_visual();
        let start = keys.at;
        let key = keys.next()?.to_string();
        let long = if matches!(key.as_str(), "g" | "z" | "Z" | "[" | "]") { format!("{key}{}", keys.next()?) } else { key.clone() };

        if let Some(op) = match long.as_str() { "d" | "c" | "y" | ">" | "<" | "=" => Some(long.clone()), "gu" | "gU" | "g~" | "gc" => Some(long.clone()), _ => None } {
            if visual {
                let (range, lines) = self.selected(desk);
                self.mode = Mode::Normal;
                self.operate(&op, range, lines, register, times, desk);
                return Ok(op != "y");
            }
            let more = keys.count();
            let all = times * more.unwrap_or(1);
            let given = count.or(more).map(|_| all);
            let from = desk.at;
            // The same key again means whole lines: dd, yy, gUU, gcc.
            let last = op.chars().last().unwrap_or_default().to_string();
            let (range, lines) = if keys.peek() == Some(&last) || (op.len() == 2 && keys.peek() == Some("g") && keys.keys.get(keys.at + 1).is_some_and(|k| *k == last)) {
                let end = desk.down(from, all - 1).ok_or(Stop::Bad)?;
                (desk.line_start(from)..desk.after(desk.line_end(end)), true)
            } else if matches!(keys.peek(), Some("i" | "a")) {
                let around = keys.next()? == "a";
                desk.object(around, keys.char()?, all, from).ok_or(Stop::Bad)?
            } else {
                // cw leaves the space after the word alone.
                let on_word = desk.char(from).is_some_and(|c| !c.is_whitespace());
                let word_end = (op == "c" && on_word).then(|| keys.peek()).flatten().and_then(|k| match k { "w" => Some("e"), "W" => Some("E"), _ => None });
                let clamp = matches!(keys.peek(), Some("w" | "W"));
                let motion = match word_end {
                    Some(end) => {
                        let mut to = from;
                        for i in 0..all {
                            // On the last letter of a word, cw changes only that letter.
                            let single = i == 0 && desk.char(desk.after(from)).is_none_or(|n| motion::class(n, end == "E") != motion::class(desk.char(from).unwrap_or(' '), end == "E"));
                            to = if single { from } else { desk.word_end(to, end == "E") };
                        }
                        Motion { to, kind: Kind::Inclusive }
                    }
                    None => self.motion(&mut keys, given, desk)?,
                };
                if keys.keys.last().is_some_and(|k| k == "/" || k == "?") {
                    return Err(Stop::More);
                }
                let (mut a, mut b) = (from.min(motion.to), from.max(motion.to));
                match motion.kind {
                    Kind::Lines => (desk.line_start(a)..desk.after(desk.line_end(b)), true),
                    Kind::Inclusive => (a..desk.after(b), false),
                    Kind::Exclusive => {
                        if clamp && desk.text[a..b].contains('\n') {
                            // dw at the end of a line does not pull the next one up.
                            let tail = desk.text[a..b].trim_end_matches(|c: char| c.is_whitespace()).len();
                            b = (a + tail).max(desk.line_end(a).min(b));
                            if b == a { b = desk.line_end(a) }
                        } else if b > a && b == desk.line_start(b) && desk.text[a..b].contains('\n') {
                            b -= 1;
                            if desk.text[desk.line_start(a)..a].trim().is_empty() && b > a {
                                a = desk.line_start(a);
                                self.operate(&op, a..desk.after(b), true, register, 1, desk);
                                return Ok(op != "y");
                            }
                        }
                        (a..b, false)
                    }
                }
            };
            self.operate(&op, range, lines, register, 1, desk);
            return Ok(op != "y");
        }

        if visual {
            match long.as_str() {
                "v" | "V" => {
                    let now = if long == "v" { Mode::Visual } else { Mode::Lines };
                    self.mode = if self.mode == now { Mode::Normal } else { now };
                    return Ok(false);
                }
                "o" | "O" => {
                    std::mem::swap(&mut self.anchor, &mut desk.at);
                    return Ok(false);
                }
                "x" | "X" | "D" | "<Del>" | "<BS>" | "s" | "S" | "R" | "C" | "Y" | "~" | "u" | "U" | "J" | "r" | "p" | "P" => {
                    let (range, own_lines) = self.selected(desk);
                    let whole = matches!(long.as_str(), "X" | "D" | "S" | "R" | "C" | "Y");
                    let (range, lines) = if whole && !own_lines { (desk.line_start(range.start)..desk.after(desk.line_end(desk.before(range.end).max(range.start))), true) } else { (range, own_lines) };
                    match long.as_str() {
                        "r" => {
                            let with = keys.char()?;
                            let new: String = desk.text[range.clone()].chars().map(|c| if c == '\n' { c } else { with }).collect();
                            desk.replace(range.clone(), &new);
                            desk.at = range.start;
                        }
                        "J" => {
                            let lines = desk.text[range.clone()].trim_end_matches('\n').matches('\n').count().max(1);
                            desk.at = range.start;
                            desk.join(lines, true);
                        }
                        "p" | "P" => {
                            let (text, by_line) = self.register(register, desk);
                            if long == "p" {
                                let old = desk.text[range.clone()].to_string();
                                self.store(None, old, lines, desk);
                            }
                            let text = match (lines, by_line) { (false, true) => format!("\n{text}"), (true, false) => format!("{text}\n"), _ => text };
                            desk.replace(range.clone(), &text);
                            desk.at = if by_line { desk.first_word(range.start + !lines as usize) } else { desk.before(range.start + text.len()).max(range.start) };
                        }
                        _ => {
                            let op = match long.as_str() { "s" | "S" | "R" | "C" => "c", "Y" => "y", "~" => "g~", "u" => "gu", "U" => "gU", _ => "d" };
                            self.mode = Mode::Normal;
                            self.operate(op, range, lines, register, 1, desk);
                            return Ok(op != "y");
                        }
                    }
                    self.mode = Mode::Normal;
                    return Ok(true);
                }
                "I" | "A" => {
                    let (range, _) = self.selected(desk);
                    desk.at = if long == "I" { range.start } else { range.end };
                    self.begin_insert(desk, 1, false);
                    return Ok(true);
                }
                "i" | "a" => {
                    let object = keys.char()?;
                    let (range, lines) = desk.object(long == "a", object, times, desk.at).ok_or(Stop::Bad)?;
                    self.anchor = range.start;
                    desk.at = desk.before(range.end).max(range.start);
                    if lines { self.mode = Mode::Lines }
                    return Ok(false);
                }
                ":" => {
                    let (range, _) = self.selected(desk);
                    self.marks.insert('<', range.start);
                    self.marks.insert('>', desk.before(range.end).max(range.start));
                    self.prompt = Some((':', "'<,'>".into()));
                    self.mode = Mode::Normal;
                    desk.at = range.start;
                    return Ok(false);
                }
                _ => {}
            }
        }

        let say = |desk: &mut Desk, name: &str| desk.host.push(Host::Command(name.into()));
        let named = match long.as_str() {
            "gd" | "gD" => "Go to Declaration", "gr" => "Find Usages", "gi" => "Go to Implementation", "K" => "Quick Documentation",
            "[d" => "Previous Problem", "]d" => "Next Problem", "[c" => "Previous Change", "]c" => "Next Change",
            "za" => "Fold or Unfold", "zo" | "zc" => "Fold or Unfold", "zM" => "Fold All", "zR" => "Unfold All",
            "<C-o>" => "Back", "<C-i>" => "Forward", "gt" => "Next Tab", "gT" => "Previous Tab", "gs" => "Go to Symbol",
            _ => "",
        };
        if !named.is_empty() {
            say(desk, named);
            return Ok(false);
        }
        match long.as_str() {
            "v" | "V" => {
                self.mode = if long == "v" { Mode::Visual } else { Mode::Lines };
                self.anchor = desk.at;
            }
            "<C-v>" => { desk.host.push(Host::Say("Block selection is not there yet. Alt and dragging, or Add Caret Below, do the same.".into())); }
            "gv" => {
                if let (Some(a), Some(b)) = (self.marks.get(&'<').copied(), self.marks.get(&'>').copied()) {
                    (self.anchor, desk.at, self.mode) = (a.min(desk.text.len()), b.min(desk.text.len()), Mode::Visual);
                }
            }
            "x" | "<Del>" | "X" | "D" | "C" | "s" | "S" | "Y" => {
                let (op, motion) = match long.as_str() { "X" => ("d", "h"), "D" => ("d", "$"), "C" => ("c", "$"), "s" => ("c", "l"), "S" => ("c", "c"), "Y" => ("y", "y"), _ => ("d", "l") };
                if matches!(motion, "l" | "$") && desk.at == desk.line_end(desk.at) {
                    if op == "c" { self.begin_insert(desk, 1, false) }
                    return Ok(true);
                }
                let mut same: Vec<String> = register.map(|r| vec!["\"".into(), r.to_string()]).unwrap_or_default();
                same.extend([op.into()]);
                same.extend(times.to_string().chars().filter(|_| times > 1).map(|c| c.to_string()));
                same.push(motion.into());
                self.command(&same, desk)?;
                return Ok(op != "y");
            }
            "i" | "<Insert>" => { self.begin_insert(desk, times, false); return Ok(true) }
            "a" => { if desk.at < desk.line_end(desk.at) { desk.at = desk.after(desk.at) } self.begin_insert(desk, times, false); return Ok(true) }
            "I" => { desk.at = desk.first_word(desk.at); self.begin_insert(desk, times, false); return Ok(true) }
            "A" => { desk.at = desk.line_end(desk.at); self.begin_insert(desk, times, false); return Ok(true) }
            "o" | "O" => {
                let mut indent = desk.indent_at(desk.at);
                if long == "o" {
                    let end = desk.line_end(desk.at);
                    if desk.text[..end].trim_end_matches([' ', '\t']).ends_with(['{', '(', '[', ':']) { indent.push_str(desk.view.indent) }
                    desk.replace(end..end, &format!("\n{indent}"));
                } else {
                    let start = desk.line_start(desk.at);
                    desk.replace(start..start, &format!("{indent}\n"));
                    desk.at = start + indent.len();
                }
                self.begin_insert(desk, times, true);
                return Ok(true);
            }
            "p" | "P" => {
                let (text, lines) = self.register(register, desk);
                if text.is_empty() { return Err(Stop::Bad) }
                let text = text.repeat(times.min(10_000));
                if lines {
                    let at = if long == "P" { desk.line_start(desk.at) } else { desk.after(desk.line_end(desk.at)) };
                    // The last line may have no line break of its own.
                    let last = long == "p" && at == desk.text.len() && !desk.text.ends_with('\n');
                    let new = if last { format!("\n{}", text.trim_end_matches('\n')) } else { text };
                    desk.replace(at..at, &new);
                    desk.at = desk.first_word(at + last as usize);
                } else {
                    let at = if long == "P" || desk.at == desk.line_end(desk.at) { desk.at } else { desk.after(desk.at) };
                    desk.replace(at..at, &text);
                    desk.at = if text.contains('\n') { at } else { desk.before(at + text.len()) };
                }
                return Ok(true);
            }
            "u" => desk.host.extend(std::iter::repeat_n(Host::Undo, times.min(100))),
            "<C-r>" => desk.host.extend(std::iter::repeat_n(Host::Redo, times.min(100))),
            "r" => {
                let with = keys.next()?.to_string();
                let with = match with.as_str() { "<CR>" => "\n".to_string(), k if k.chars().count() == 1 => k.to_string(), _ => return Err(Stop::Bad) };
                let mut end = desk.at;
                for _ in 0..times {
                    if end >= desk.line_end(desk.at) { return Err(Stop::Bad) }
                    end = desk.after(end);
                }
                let at = desk.at;
                desk.replace(at..end, &if with == "\n" { with.clone() } else { with.repeat(times) });
                desk.at = if with == "\n" { at + 1 } else { at + with.len() * (times - 1) };
                return Ok(true);
            }
            "~" => {
                let mut end = desk.at;
                for _ in 0..times { if end < desk.line_end(desk.at) { end = desk.after(end) } }
                let range = desk.at..end;
                let new = turned(&desk.text[range.clone()]);
                desk.replace(range.clone(), &new);
                desk.at = range.start + new.len();
                return Ok(true);
            }
            "J" | "gJ" => { desk.join(times.max(2) - 1, long == "J"); return Ok(true) }
            "<C-a>" | "<C-x>" => {
                let by = if long == "<C-a>" { times as i64 } else { -(times as i64) };
                desk.add(by).ok_or(Stop::Bad)?;
                return Ok(true);
            }
            "." => {
                let mut change = self.change.clone();
                if change.keys.is_empty() || self.depth > 20 { return Err(Stop::Bad) }
                if count.is_some() {
                    // A new count takes the place of the old one.
                    let old = Keys { keys: &change.keys, at: 0 }.count_len();
                    change.keys.splice(..old, times.to_string().chars().map(|c| c.to_string()));
                }
                if let Some((mode, lines, chars)) = change.span {
                    self.mode = mode;
                    self.anchor = desk.at;
                    if lines > 0 { desk.at = desk.down(desk.at, lines).unwrap_or(desk.at); desk.at = desk.line_start(desk.at) }
                    for _ in 0..chars { if desk.at < desk.line_end(desk.at) { desk.at = desk.after(desk.at) } }
                }
                self.depth += 1;
                let result = self.command(&change.keys, desk);
                if self.mode == Mode::Insert {
                    let typed = change.typed.clone().unwrap_or_default();
                    desk.replace(desk.at..desk.at, &typed);
                    self.end_insert(desk);
                }
                self.depth -= 1;
                self.change = change;
                self.mode = Mode::Normal;
                result?;
            }
            "m" => { let name = keys.char()?; self.marks.insert(name, desk.at); }
            "q" => match self.recording.take() {
                Some((name, mut list)) => {
                    list.pop();
                    self.macros.insert(name, list);
                }
                None => { let name = keys.char()?; self.recording = Some((name, Vec::new())); }
            },
            "@" => {
                let name = keys.char()?;
                let name = if name == '@' { self.last_macro.ok_or(Stop::Bad)? } else { name };
                let list = self.macros.get(&name).cloned().ok_or(Stop::Bad)?;
                if self.depth > 20 { return Err(Stop::Bad) }
                self.last_macro = Some(name);
                self.depth += 1;
                for _ in 0..times.min(10_000) {
                    self.keys.clear();
                    for record in &list {
                        match record {
                            Record::Key(key) => self.press(key, desk),
                            Record::Typed(text) => { desk.replace(desk.at..desk.at, text); self.end_insert(desk) }
                        }
                    }
                }
                self.depth -= 1;
            }
            ":" => self.prompt = Some((':', count.map_or(String::new(), |n| format!(".,.+{}", n - 1)))),
            "&" => self.ex("s", desk),
            "zz" | "z." => desk.host.push(Host::Scroll('z')),
            "zt" => desk.host.push(Host::Scroll('t')),
            "zb" => desk.host.push(Host::Scroll('b')),
            "ZZ" => desk.host.extend([Host::Save, Host::Close]),
            "ZQ" => desk.host.push(Host::Close),
            "<C-e>" => desk.host.push(Host::ScrollBy(times as i64)),
            "<C-y>" => desk.host.push(Host::ScrollBy(-(times as i64))),
            "<C-w>" => {
                let what = keys.next()?;
                let name = match what { "v" => "Split Right", "s" => "Split Down", "w" | "<C-w>" | "h" | "j" | "k" | "l" => "Go to Next Split", "q" | "c" => { desk.host.push(Host::Close); return Ok(false) } "o" => "Join All Splits", _ => return Err(Stop::Bad) };
                say(desk, name);
            }
            _ => {
                keys.at = start;
                let motion = self.motion(&mut keys, count, desk)?;
                // Selections grow over a line's end; the plain caret does not go there.
                desk.at = motion.to;
            }
        }
        Ok(false)
    }

    /// What is selected, as text to work on.
    fn selected(&mut self, desk: &Desk) -> (Range<usize>, bool) {
        let (a, b) = (self.anchor.min(desk.at), self.anchor.max(desk.at));
        self.marks.insert('<', a);
        self.marks.insert('>', b);
        if self.mode == Mode::Lines { (desk.line_start(a)..desk.after(desk.line_end(b)), true) } else { (a..desk.after(b), false) }
    }

    fn operate(&mut self, op: &str, range: Range<usize>, lines: bool, register: Option<char>, times: usize, desk: &mut Desk) {
        self.column = None;
        let text = desk.text[range.clone()].to_string();
        let start = desk.at;
        match op {
            "y" => {
                self.store_yank(register, text, lines, desk);
                desk.at = if lines { if desk.line_start(start) == range.start { start } else { desk.same_column(start, range.start) } } else { range.start };
            }
            "d" => {
                self.store(register, text, lines, desk);
                if lines && range.end == desk.text.len() && !desk.text.ends_with('\n') && range.start > 0 {
                    // The last line goes with the line break before it.
                    desk.replace(range.start - 1..range.end, "");
                    desk.at = desk.first_word(range.start - 1);
                } else {
                    desk.replace(range.clone(), "");
                    desk.at = if lines { desk.first_word(range.start.min(desk.last_line())) } else { range.start };
                }
            }
            "c" => {
                self.store(register, text.clone(), lines, desk);
                if lines {
                    let indent = desk.indent_at(range.start);
                    let end = range.end - text.ends_with('\n') as usize;
                    desk.replace(range.start..end, &indent);
                    desk.at = range.start + indent.len();
                } else {
                    desk.replace(range.clone(), "");
                    desk.at = range.start;
                }
                self.begin_insert(desk, 1, false);
            }
            ">" | "<" => {
                let unit = desk.view.indent.to_string();
                let wide = if unit == "\t" { 1 } else { unit.len() };
                let from = desk.line_start(range.start);
                let end = range.end - (range.end > from && desk.text[..range.end].ends_with('\n')) as usize;
                let end = desk.line_end(end.max(from));
                let new: Vec<String> = desk.text[from..end].split('\n').map(|l| {
                    if op == ">" { return if l.is_empty() { String::new() } else { unit.repeat(times) + l } }
                    let mut rest = l;
                    for _ in 0..times {
                        rest = rest.strip_prefix('\t').unwrap_or_else(|| &rest[rest.bytes().take(wide.max(if unit == "\t" { 4 } else { 0 })).take_while(|b| *b == b' ').count()..]);
                    }
                    rest.to_string()
                }).collect();
                desk.replace(from..end, &new.join("\n"));
                desk.at = desk.first_word(from);
            }
            "gu" | "gU" | "g~" => {
                let new = match op { "gu" => text.to_lowercase(), "gU" => text.to_uppercase(), _ => turned(&text) };
                desk.replace(range.clone(), &new);
                desk.at = if lines { start.min(desk.text.len()) } else { range.start };
            }
            "=" => { desk.host.push(Host::Command("Reformat Code".into())); desk.at = range.start }
            "gc" => { desk.host.push(Host::Comment(range.start..desk.before(range.end).max(range.start))); desk.at = range.start }
            _ => {}
        }
    }

    // ---------------------------------------------------------------- registers

    fn store_yank(&mut self, register: Option<char>, text: String, lines: bool, desk: &mut Desk) {
        self.registers.insert('0', (whole(&text, lines), lines));
        self.store(register, text.clone(), lines, desk);
        // What is copied is copied for other programs too. What is deleted is not.
        if register.is_none() {
            let text = whole(&text, lines);
            self.clipboard = text.clone();
            desk.host.push(Host::Copy(text));
        }
    }

    fn store(&mut self, register: Option<char>, text: String, lines: bool, desk: &mut Desk) {
        let text = whole(&text, lines);
        match register {
            Some('_') => return,
            Some('+' | '*') => { self.clipboard = text.clone(); desk.host.push(Host::Copy(text.clone())) }
            Some(c) if c.is_ascii_uppercase() => {
                let own = self.registers.entry(c.to_ascii_lowercase()).or_default();
                own.0.push_str(&text);
                own.1 |= lines;
            }
            Some(c) => { self.registers.insert(c, (text.clone(), lines)); }
            None => {}
        }
        if !matches!(register, Some('+' | '*')) {
            self.clipboard = (desk.view.clipboard)();
        }
        self.registers.insert('"', (text, lines));
    }

    fn register(&self, register: Option<char>, desk: &Desk) -> (String, bool) {
        let outside = || { let text = (desk.view.clipboard)(); let lines = text.ends_with('\n'); (text, lines) };
        match register {
            Some('+' | '*') => outside(),
            Some(c) => self.registers.get(&c.to_ascii_lowercase()).cloned().unwrap_or_default(),
            // Something copied elsewhere since then is what one wants to paste.
            None => {
                let now = outside();
                if !now.0.is_empty() && now.0 != self.clipboard { now } else { self.registers.get(&'"').cloned().unwrap_or_default() }
            }
        }
    }
}

fn whole(text: &str, lines: bool) -> String {
    if lines && !text.ends_with('\n') { format!("{text}\n") } else { text.to_string() }
}

fn turned(text: &str) -> String {
    text.chars().flat_map(|c| if c.is_lowercase() { c.to_uppercase().collect::<Vec<_>>() } else { c.to_lowercase().collect() }).collect()
}

/// Keys of one command, read from left to right.
struct Keys<'a> {
    keys: &'a [String],
    at: usize,
}

impl<'a> Keys<'a> {
    fn peek(&self) -> Option<&'a str> {
        self.keys.get(self.at).map(String::as_str)
    }
    fn next(&mut self) -> Result<&'a str, Stop> {
        let key = self.peek().ok_or(Stop::More)?;
        self.at += 1;
        Ok(key)
    }
    fn char(&mut self) -> Result<char, Stop> {
        let key = self.next()?;
        let mut chars = key.chars();
        match (chars.next(), chars.next()) { (Some(c), None) => Ok(c), _ if key == "<Tab>" => Ok('\t'), _ => Err(Stop::Bad) }
    }
    fn count_len(&self) -> usize {
        let digit = |k: &String| k.len() == 1 && k.as_bytes()[0].is_ascii_digit();
        if self.keys.get(self.at).is_none_or(|k| !digit(k) || k == "0") { return 0 }
        self.keys[self.at..].iter().take_while(|k| digit(k)).count()
    }
    fn count(&mut self) -> Option<usize> {
        let len = self.count_len();
        let number = self.keys[self.at..self.at + len].concat().parse::<usize>().ok().map(|n| n.min(1_000_000));
        self.at += len;
        number
    }
}

#[cfg(test)]
mod tests;
