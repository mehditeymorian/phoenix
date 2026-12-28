//! Where keys lead, and what text objects cover.
use super::{Desk, Keys, Mode, Stop, Vim};
use regex::Regex;
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// Up to the target, without it.
    Exclusive,
    Inclusive,
    Lines,
}

pub struct Motion {
    pub to: usize,
    pub kind: Kind,
}

/// 0 for space, 1 for words, 2 for signs. A big word is anything but space.
pub fn class(c: char, big: bool) -> u8 {
    if c.is_whitespace() { 0 } else if big || c.is_alphanumeric() || c == '_' { 1 } else { 2 }
}

impl Desk<'_> {
    pub fn char(&self, at: usize) -> Option<char> {
        self.text[at.min(self.text.len())..].chars().next()
    }
    pub fn after(&self, at: usize) -> usize {
        at + self.char(at).map_or(0, char::len_utf8)
    }
    pub fn before(&self, at: usize) -> usize {
        at - self.text[..at].chars().next_back().map_or(0, char::len_utf8)
    }
    pub fn line_start(&self, at: usize) -> usize {
        self.text[..at.min(self.text.len())].rfind('\n').map_or(0, |i| i + 1)
    }
    /// Before the line break.
    pub fn line_end(&self, at: usize) -> usize {
        self.text[at.min(self.text.len())..].find('\n').map_or(self.text.len(), |i| at + i)
    }
    /// Start of the last line that has text or stands before the final break.
    pub fn last_line(&self) -> usize {
        self.line_start(self.text.len() - self.text.ends_with('\n') as usize)
    }
    /// Start of a line, from 0.
    pub fn line(&self, number: usize) -> usize {
        if number == 0 { return 0 }
        self.text.match_indices('\n').nth(number - 1).map_or(self.last_line(), |(i, _)| i + 1).min(self.last_line().max(self.line_start(self.text.len()).min(self.last_line())))
    }
    pub fn number(&self, at: usize) -> usize {
        self.text[..at].matches('\n').count()
    }
    pub fn first_word(&self, at: usize) -> usize {
        let start = self.line_start(at);
        let end = self.line_end(at);
        end.min(start + self.text[start..end].len() - self.text[start..end].trim_start().len())
    }
    pub fn indent_at(&self, at: usize) -> String {
        let start = self.line_start(at);
        self.text[start..self.first_word(at)].to_string()
    }
    pub fn down(&self, at: usize, lines: usize) -> Option<usize> {
        let mut at = at;
        for _ in 0..lines {
            let end = self.line_end(at);
            if end >= self.text.len() { return None }
            at = end + 1;
        }
        // The empty line after the last break is not a line for Vim.
        if lines > 0 && at == self.text.len() && self.text.ends_with('\n') { None } else { Some(at) }
    }
    pub fn up(&self, at: usize, lines: usize) -> Option<usize> {
        let mut at = self.line_start(at);
        for _ in 0..lines {
            if at == 0 { return None }
            at = self.line_start(at - 1);
        }
        Some(at)
    }
    fn at_column(&self, line: usize, column: usize) -> usize {
        let end = self.line_end(line);
        self.text[line..end].char_indices().nth(column).map_or(end, |(i, _)| line + i)
    }
    pub fn same_column(&self, from: usize, line: usize) -> usize {
        self.at_column(line, self.text[self.line_start(from)..from].chars().count())
    }

    pub fn replace(&mut self, range: Range<usize>, with: &str) {
        let end = range.start + with.len();
        self.text.to_mut().replace_range(range, with);
        self.at = end;
    }

    /// Joins the next lines to this one.
    pub fn join(&mut self, lines: usize, space: bool) {
        for _ in 0..lines {
            let end = self.line_end(self.at);
            if end >= self.text.len() { return }
            let next = end + 1;
            let skip = if space { self.first_word(next) } else { next };
            let glue = if !space || skip == self.line_end(next) || self.text[..end].ends_with([' ', '\t']) || self.char(skip) == Some(')') { "" } else { " " };
            self.replace(end..skip, glue);
            self.at = end;
        }
    }

    /// Adds to the number at the caret or after it.
    pub fn add(&mut self, by: i64) -> Option<()> {
        let (start, end) = (self.line_start(self.at), self.line_end(self.at));
        let found = Regex::new(r"-?\d+").ok()?.find_iter(&self.text[start..end]).map(|m| start + m.start()..start + m.end()).find(|r| r.end > self.at)?;
        let old = self.text[found.clone()].to_string();
        let digits = old.trim_start_matches('-');
        let wide = if digits.starts_with('0') && digits.len() > 1 { digits.len() } else { 0 };
        let new = old.parse::<i64>().ok()?.checked_add(by)?;
        let new = if new < 0 { format!("-{:0wide$}", -new) } else { format!("{new:0wide$}") };
        self.replace(found, &new);
        self.at = self.before(self.at);
        Some(())
    }

    fn word_forward(&self, at: usize, big: bool) -> usize {
        let mut i = at;
        let Some(first) = self.char(i) else { return at };
        let own = class(first, big);
        if own != 0 {
            while self.char(i).is_some_and(|c| class(c, big) == own) { i = self.after(i) }
        }
        while self.char(i).is_some_and(char::is_whitespace) {
            if i != at && self.char(i) == Some('\n') && self.line_start(i) == i { return i }
            i = self.after(i);
        }
        i
    }
    pub fn word_back(&self, at: usize, big: bool) -> usize {
        let mut i = self.before(at);
        while i > 0 && self.char(i).is_some_and(char::is_whitespace) {
            if self.char(i) == Some('\n') && self.line_start(i) == i { return i }
            i = self.before(i);
        }
        let Some(own) = self.char(i).map(|c| class(c, big)) else { return i };
        while i > 0 && self.char(self.before(i)).is_some_and(|c| class(c, big) == own) { i = self.before(i) }
        i
    }
    pub fn word_end(&self, at: usize, big: bool) -> usize {
        let mut i = self.after(at);
        while self.char(i).is_some_and(char::is_whitespace) { i = self.after(i) }
        let Some(own) = self.char(i).map(|c| class(c, big)) else { return self.before(self.text.len()) };
        while self.char(self.after(i)).is_some_and(|c| class(c, big) == own) { i = self.after(i) }
        i
    }
    fn word_end_back(&self, at: usize, big: bool) -> usize {
        let mut i = at;
        if let Some(own) = self.char(i).map(|c| class(c, big)).filter(|c| *c != 0) {
            while i > 0 && self.char(i).is_some_and(|c| class(c, big) == own) { i = self.before(i) }
            if i == 0 { return 0 }
        } else {
            i = self.before(i);
        }
        while i > 0 && self.char(i).is_some_and(char::is_whitespace) { i = self.before(i) }
        i
    }
    fn paragraph(&self, at: usize, forward: bool) -> usize {
        let mut line = self.line_start(at);
        let empty = |l: usize| self.line_end(l) == l;
        let mut seen = !empty(line);
        loop {
            let next = if forward { self.down(line, 1) } else { self.up(line, 1) };
            match next {
                None => return if forward { self.text.len() } else { 0 },
                Some(l) if empty(l) && seen => return l,
                Some(l) => { seen |= !empty(l); line = l }
            }
        }
    }

    /// The bracket that belongs to the one at the caret or after it on the line.
    fn pair(&self, at: usize) -> Option<usize> {
        let end = self.line_end(at);
        let from = at + self.text[at..end].find(['(', ')', '[', ']', '{', '}'])?;
        let own = self.char(from)?;
        let (open, close, forward) = match own { '(' => ('(', ')', true), '[' => ('[', ']', true), '{' => ('{', '}', true), ')' => ('(', ')', false), ']' => ('[', ']', false), _ => ('{', '}', false) };
        if forward { self.closing(from + 1, open, close) } else { self.opening(from, open, close) }
    }
    fn closing(&self, from: usize, open: char, close: char) -> Option<usize> {
        let mut depth = 0;
        for (i, c) in self.text[from..].char_indices() {
            if c == open { depth += 1 } else if c == close { if depth == 0 { return Some(from + i) } depth -= 1 }
        }
        None
    }
    fn opening(&self, before: usize, open: char, close: char) -> Option<usize> {
        let mut depth = 0;
        for (i, c) in self.text[..before].char_indices().rev() {
            if c == close { depth += 1 } else if c == open { if depth == 0 { return Some(i) } depth -= 1 }
        }
        None
    }

    /// `iw`, `a"`, `i(`, `at`, `ip`: what it covers, and whether by whole lines.
    pub fn object(&self, around: bool, what: char, times: usize, at: usize) -> Option<(Range<usize>, bool)> {
        match what {
            'w' | 'W' => {
                let big = what == 'W';
                let (line, end) = (self.line_start(at), self.line_end(at));
                let same = |i: usize, c: char| class(c, big) == class(self.char(i).unwrap_or(' '), big);
                let run = |from: usize| { let mut e = from; while e < end && self.char(e).is_some_and(|c| same(from, c)) { e = self.after(e) } e };
                let mut start = at;
                while start > line && self.char(self.before(start)).is_some_and(|c| same(at, c)) { start = self.before(start) }
                let on_space = self.char(at).is_none_or(char::is_whitespace);
                let mut to = run(at);
                for _ in 1..times { to = run(to); if around { to = run(to) } }
                if around {
                    let more = run(to);
                    if on_space || (more > to && self.char(to).is_some_and(char::is_whitespace)) { to = more }
                    else { while start > line && self.char(self.before(start)).is_some_and(|c| c == ' ' || c == '\t') { start = self.before(start) } }
                }
                Some((start..to, false))
            }
            '"' | '\'' | '`' => {
                let (line, end) = (self.line_start(at), self.line_end(at));
                let mut marks = Vec::new();
                let mut escaped = false;
                for (i, c) in self.text[line..end].char_indices() {
                    if c == what && !escaped { marks.push(line + i) }
                    escaped = c == '\\' && !escaped;
                }
                let (a, b) = marks.chunks_exact(2).map(|p| (p[0], p[1])).find(|p| at <= p.1)?;
                if !around { return Some((a + 1..b, false)) }
                let mut to = b + 1;
                while to < end && self.char(to).is_some_and(|c| c == ' ' || c == '\t') { to += 1 }
                let mut from = a;
                if to == b + 1 { while from > line && self.char(from - 1).is_some_and(|c| c == ' ' || c == '\t') { from -= 1 } }
                Some((from..to, false))
            }
            '(' | ')' | 'b' | '[' | ']' | '{' | '}' | 'B' | '<' | '>' => {
                let (open, close) = match what { '(' | ')' | 'b' => ('(', ')'), '[' | ']' => ('[', ']'), '<' | '>' => ('<', '>'), _ => ('{', '}') };
                let mut a = if self.char(at) == Some(open) { at } else { self.opening(at, open, close)? };
                for _ in 1..times { a = self.opening(a, open, close)? }
                let b = self.closing(a + 1, open, close)?;
                if around { return Some((a..b + 1, false)) }
                // A block on its own lines is taken by lines, so the brackets stay where they are.
                let (first, last) = (self.line_end(a + 1), self.line_start(b));
                if first < last && self.text[a + 1..first].trim().is_empty() && self.text[last..b].trim().is_empty() {
                    return (first + 1 < last).then_some((first + 1..last, true)).or(Some((a + 1..b, false)));
                }
                Some((a + 1..b, false))
            }
            't' => {
                let tag = Regex::new(r"<(/?)([A-Za-z][\w.:-]*)(?:[^<>]*?)(/?)>").ok()?;
                let mut open: Vec<(String, Range<usize>)> = Vec::new();
                let mut around_us = Vec::new();
                for t in tag.captures_iter(&self.text) {
                    let all = t.get(0)?.range();
                    if &t[3] == "/" { continue }
                    if t[1].is_empty() { open.push((t[2].to_string(), all)); continue }
                    // Tags without an end, such as <br>, are passed over.
                    if let Some(i) = open.iter().rposition(|o| o.0 == t[2]) {
                        let start = open[i].1.clone();
                        open.truncate(i);
                        if start.start <= at && at < all.end { around_us.push((start, all)) }
                    }
                }
                let (a, b) = around_us.into_iter().nth(times - 1)?;
                Some((if around { a.start..b.end } else { a.end..b.start }, false))
            }
            'p' => {
                let blank = |l: usize| self.text[l..self.line_end(l)].trim().is_empty();
                let own = blank(self.line_start(at));
                let (mut a, mut b) = (self.line_start(at), self.line_start(at));
                while let Some(l) = self.up(a, 1).filter(|l| blank(*l) == own) { a = l }
                while let Some(l) = self.down(b, 1).filter(|l| blank(*l) == own) { b = l }
                if around { while let Some(l) = self.down(b, 1).filter(|l| blank(*l) != own) { b = l } }
                Some((a..self.after(self.line_end(b)), true))
            }
            _ => None,
        }
    }
}

/// Vim's word boundaries, and small letters that also find capitals.
pub fn pattern(text: &str) -> Option<Regex> {
    finder(text, true)
}

/// For commands that change text, which keep to the letters as written unless told otherwise.
pub fn exact(text: &str) -> Option<Regex> {
    finder(text, false)
}

fn finder(text: &str, smart: bool) -> Option<Regex> {
    let plain = text.replace("\\<", "\\b").replace("\\>", "\\b").replace("\\v", "").replace("\\c", "").replace("\\C", "");
    let small = !text.contains("\\C") && (text.contains("\\c") || smart && !text.chars().any(char::is_uppercase));
    let make = |t: &str| regex::RegexBuilder::new(t).case_insensitive(small).multi_line(true).build().ok();
    make(&plain).or_else(|| make(&regex::escape(text)))
}

impl Vim {
    pub(super) fn matches(&self, desk: &Desk) -> Vec<Range<usize>> {
        let Some(find) = self.search.as_ref().and_then(|s| pattern(&s.0)) else { return Vec::new() };
        find.find_iter(&desk.text).filter(|m| !m.is_empty()).take(20_000).map(|m| m.range()).collect()
    }

    fn next_match(&self, desk: &mut Desk, forward: bool, times: usize) -> Result<usize, Stop> {
        let all = self.matches(desk);
        if all.is_empty() {
            let text = self.search.as_ref().map_or("", |s| s.0.as_str());
            desk.host.push(super::Host::Say(format!("{text} is not in this file")));
            return Err(Stop::Bad);
        }
        let now = if forward { all.partition_point(|m| m.start <= desk.at) } else { all.partition_point(|m| m.start < desk.at) + all.len() - 1 };
        let index = if forward { now + times - 1 } else { now + all.len() * times - (times - 1) };
        desk.host.push(super::Host::Marked(all.clone()));
        Ok(all[index % all.len()].start)
    }

    pub(super) fn motion(&mut self, keys: &mut Keys, count: Option<usize>, desk: &mut Desk) -> Result<Motion, Stop> {
        use Kind::*;
        let times = count.unwrap_or(1);
        let at = desk.at;
        let key = keys.next()?;
        let half = (desk.view.rows / 2).max(1);
        let page = desk.view.rows.saturating_sub(2).max(1);
        let keep = matches!(key, "j" | "k" | "<Up>" | "<Down>" | "<C-d>" | "<C-u>" | "<C-f>" | "<C-b>" | "<C-n>" | "<C-p>");
        let each = |f: &dyn Fn(usize) -> usize| (0..times).fold(at, |p, _| f(p));
        let motion = match key {
            "h" | "<Left>" | "<BS>" => { let line = desk.line_start(at); if at == line && key != "<BS>" { return Err(Stop::Bad) } Motion { to: each(&|p| if p > line || key == "<BS>" { desk.before(p) } else { p }), kind: Exclusive } }
            "l" | "<Right>" | " " => { let end = desk.line_end(at); Motion { to: each(&|p| if p < end || key == " " { desk.after(p) } else { p }), kind: Exclusive } }
            "j" | "k" | "<Up>" | "<Down>" | "<C-d>" | "<C-u>" | "<C-f>" | "<C-b>" => {
                let down = matches!(key, "j" | "<Down>" | "<C-d>" | "<C-f>");
                let lines = match key { "<C-d>" | "<C-u>" => count.unwrap_or(half), "<C-f>" | "<C-b>" => page * times, _ => times };
                let column = self.column.unwrap_or_else(|| desk.text[desk.line_start(at)..at].chars().count());
                self.column = Some(column);
                let scrolls = key.starts_with("<C-");
                let line = if down { desk.down(at, lines).or_else(|| scrolls.then(|| desk.last_line())) } else { desk.up(at, lines).or(scrolls.then_some(0)) }.ok_or(Stop::Bad)?;
                let line = desk.line_start(line);
                if scrolls { desk.host.push(super::Host::ScrollBy(if down { lines as i64 } else { -(lines as i64) })) }
                Motion { to: desk.at_column(line, column), kind: Lines }
            }
            "+" | "<CR>" => Motion { to: desk.first_word(desk.down(at, times).ok_or(Stop::Bad)?), kind: Lines },
            "-" => Motion { to: desk.first_word(desk.up(at, times).ok_or(Stop::Bad)?), kind: Lines },
            "_" => Motion { to: desk.first_word(desk.down(at, times - 1).ok_or(Stop::Bad)?), kind: Lines },
            "0" | "<Home>" => Motion { to: desk.line_start(at), kind: Exclusive },
            "^" => Motion { to: desk.first_word(at), kind: Exclusive },
            "$" | "<End>" => {
                let end = desk.line_end(desk.down(at, times - 1).ok_or(Stop::Bad)?);
                Motion { to: if end > desk.line_start(end) && self.mode != Mode::Insert { desk.before(end) } else { end }, kind: Inclusive }
            }
            "|" => Motion { to: desk.at_column(desk.line_start(at), times - 1), kind: Exclusive },
            "w" | "W" => Motion { to: each(&|p| desk.word_forward(p, key == "W")), kind: Exclusive },
            "b" | "B" => Motion { to: each(&|p| desk.word_back(p, key == "B")), kind: Exclusive },
            "e" | "E" => Motion { to: each(&|p| desk.word_end(p, key == "E")), kind: Inclusive },
            "G" => Motion { to: desk.first_word(count.map_or(desk.last_line(), |n| desk.line(n - 1))), kind: Lines },
            "g" => match keys.next()? {
                "g" => Motion { to: desk.first_word(desk.line(times - 1)), kind: Lines },
                "e" => Motion { to: each(&|p| desk.word_end_back(p, false)), kind: Inclusive },
                "E" => Motion { to: each(&|p| desk.word_end_back(p, true)), kind: Inclusive },
                "j" => { let l = desk.down(at, times).ok_or(Stop::Bad)?; Motion { to: desk.same_column(at, l), kind: Exclusive } }
                "k" => { let l = desk.up(at, times).ok_or(Stop::Bad)?; Motion { to: desk.same_column(at, l), kind: Exclusive } }
                "_" => { let end = desk.line_end(at); let line = desk.line_start(at); Motion { to: desk.before(line + desk.text[line..end].trim_end().len()).max(line), kind: Inclusive } }
                _ => return Err(Stop::Bad),
            },
            "f" | "F" | "t" | "T" | ";" | "," => {
                let (way, what, repeat) = match key {
                    ";" => { let (w, c) = self.found.ok_or(Stop::Bad)?; (w, c, true) }
                    "," => { let (w, c) = self.found.ok_or(Stop::Bad)?; (if w.is_lowercase() { w.to_ascii_uppercase() } else { w.to_ascii_lowercase() }, c, true) }
                    _ => { let c = keys.char()?; let w = key.chars().next().unwrap_or('f'); self.found = Some((w, c)); (w, c, false) }
                };
                let (line, end) = (desk.line_start(at), desk.line_end(at));
                let mut to = at;
                for i in 0..times {
                    if way.is_lowercase() {
                        let mut from = desk.after(to);
                        // `;` after `t` must not stay where it is.
                        if way == 't' && (i > 0 || repeat) && desk.char(from) == Some(what) { from = desk.after(from) }
                        if from > end { return Err(Stop::Bad) }
                        to = from + desk.text[from..end].find(what).ok_or(Stop::Bad)?;
                    } else {
                        let mut before = to;
                        if way == 'T' && (i > 0 || repeat) && before > line && desk.char(desk.before(before)) == Some(what) { before = desk.before(before) }
                        to = line + desk.text[line..before].rfind(what).ok_or(Stop::Bad)?;
                    }
                    if way == 't' { to = desk.before(to) }
                    if way == 'T' { to = desk.after(to) }
                }
                Motion { to, kind: if way.is_lowercase() { Inclusive } else { Exclusive } }
            }
            "%" => match count { Some(n) => Motion { to: desk.first_word(desk.line((n.min(100) * (desk.number(desk.text.len()) + 1)).div_ceil(100).max(1) - 1)), kind: Lines }, None => Motion { to: desk.pair(at).ok_or(Stop::Bad)?, kind: Inclusive } },
            "{" | "}" => Motion { to: each(&|p| desk.paragraph(p, key == "}")), kind: Exclusive },
            "H" | "M" | "L" => {
                let last = desk.view.first + desk.view.rows.saturating_sub(1);
                let line = match key { "H" => desk.view.first + times - 1, "L" => last.saturating_sub(times - 1), _ => (desk.view.first + last) / 2 };
                Motion { to: desk.first_word(desk.line(line)), kind: Lines }
            }
            "'" | "`" => {
                let name = keys.char()?;
                let to = if matches!(name, '\'' | '`') { self.marks.get(&'\'') } else { self.marks.get(&name) };
                let to = to.copied().ok_or(Stop::Bad)?.min(desk.text.len());
                let to = if desk.text.is_char_boundary(to) { to } else { desk.line_start(0) };
                if key == "'" { Motion { to: desk.first_word(to), kind: Lines } } else { Motion { to, kind: Exclusive } }
            }
            "/" | "?" => {
                if keys.peek() == Some("<Found>") {
                    let forward = self.search.as_ref().is_none_or(|s| s.1);
                    Motion { to: self.next_match(desk, forward, times)?, kind: Exclusive }
                } else {
                    self.prompt = Some((if key == "/" { '/' } else { '?' }, String::new()));
                    return Err(Stop::More);
                }
            }
            "n" | "N" => {
                let forward = self.search.as_ref().ok_or(Stop::Bad)?.1 == (key == "n");
                Motion { to: self.next_match(desk, forward, times)?, kind: Exclusive }
            }
            "*" | "#" => {
                let mut from = at;
                let end = desk.line_end(at);
                while from < end && desk.char(from).is_some_and(|c| class(c, false) != 1) { from = desk.after(from) }
                let (range, _) = desk.object(false, 'w', 1, from).ok_or(Stop::Bad)?;
                let word = desk.text[range.clone()].to_string();
                if word.trim().is_empty() { return Err(Stop::Bad) }
                self.search = Some((format!("\\<{}\\>{}", regex::escape(&word), if word.chars().any(char::is_uppercase) { "" } else { "\\C" }), key == "*"));
                desk.at = range.start;
                Motion { to: self.next_match(desk, key == "*", times)?, kind: Exclusive }
            }
            _ => return Err(Stop::Bad),
        };
        if matches!(key, "G" | "n" | "N" | "*" | "#" | "/" | "?" | "%" | "'" | "`" | "g") {
            self.marks.insert('\'', at);
        }
        if key == "$" { self.column = Some(usize::MAX) } else if !keep { self.column = None }
        Ok(motion)
    }
}
