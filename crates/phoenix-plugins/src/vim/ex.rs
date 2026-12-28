//! What is typed after a colon.
use super::{Desk, Host, Vim, motion};
use std::ops::Range;

impl Vim {
    pub(super) fn ex(&mut self, line: &str, desk: &mut Desk) {
        let (lines, rest) = match self.lines(line, desk) {
            Some(found) => found,
            None => return desk.host.push(Host::Say(format!("{line} has a range that is not there"))),
        };
        let here = desk.number(desk.at);
        let span = |lines: &Option<Range<usize>>, or: Range<usize>| lines.clone().unwrap_or(or);
        let name_end = rest.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(rest.len());
        let (name, tail) = rest.split_at(name_end);
        let argument = tail.trim_start_matches('!').trim();
        match name {
            "" if rest.is_empty() => {
                if let Some(lines) = lines { desk.at = desk.first_word(desk.line(lines.end)) }
            }
            "w" | "write" | "wa" | "wall" | "up" | "update" => desk.host.push(Host::Save),
            "q" | "quit" | "bd" | "bdelete" | "close" | "clo" => desk.host.push(Host::Close),
            "wq" | "x" | "xit" => desk.host.extend([Host::Save, Host::Close]),
            "qa" | "qall" | "wqa" | "xa" => desk.host.extend([Host::Save, Host::Command("Quit".into())]),
            "e" | "edit" if !argument.is_empty() => desk.host.push(Host::Open(argument.into())),
            "e" | "edit" => desk.host.push(Host::Command("Go to File".into())),
            "action" => desk.host.push(Host::Command(argument.into())),
            "noh" | "nohlsearch" => desk.host.push(Host::Marked(Vec::new())),
            "sp" | "split" | "new" => desk.host.push(Host::Command("Split Down".into())),
            "vs" | "vsp" | "vsplit" | "vnew" => desk.host.push(Host::Command("Split Right".into())),
            "on" | "only" => desk.host.push(Host::Command("Join All Splits".into())),
            "bn" | "bnext" | "tabn" | "tabnext" => desk.host.push(Host::Command("Next Tab".into())),
            "bp" | "bprevious" | "tabp" | "tabprevious" => desk.host.push(Host::Command("Previous Tab".into())),
            "ls" | "buffers" => desk.host.push(Host::Command("Recent Files".into())),
            "d" | "delete" | "y" | "yank" | "j" | "join" => {
                let lines = span(&lines, here..here);
                let range = desk.line(lines.start)..desk.after(desk.line_end(desk.line(lines.end)));
                if name.starts_with('j') {
                    desk.at = range.start;
                    desk.join((lines.end - lines.start).max(1), true);
                } else {
                    let register = argument.chars().next();
                    self.operate(if name.starts_with('d') { "d" } else { "y" }, range, true, register, 1, desk);
                }
            }
            "sort" | "sor" => {
                let lines = span(&lines, 0..usize::MAX);
                let range = desk.line(lines.start)..desk.line_end(desk.line(lines.end));
                let mut all: Vec<&str> = desk.text[range.clone()].split('\n').collect();
                if argument.contains('i') { all.sort_by_key(|l| l.to_lowercase()) } else { all.sort() }
                if argument.contains('u') { all.dedup() }
                if tail.starts_with('!') { all.reverse() }
                let new = all.join("\n");
                desk.replace(range.clone(), &new);
                desk.at = range.start;
            }
            "s" | "substitute" => self.substitute(tail, span(&lines, here..here), desk),
            "g" | "global" | "v" | "vglobal" => self.global(name, tail, span(&lines, 0..usize::MAX), desk),
            "set" | "se" => desk.host.push(Host::Say("Phoenix's own settings hold here. See Settings.".into())),
            _ => desk.host.push(Host::Say(format!("Vim Keys does not know :{rest}"))),
        }
    }

    /// A range such as `%`, `3,5`, `.,$` or `'<,'>`, as lines from 0 with both ends.
    fn lines<'a>(&self, text: &'a str, desk: &Desk) -> Option<(Option<Range<usize>>, &'a str)> {
        if let Some(rest) = text.strip_prefix('%') {
            return Some((Some(0..desk.number(desk.last_line())), rest.trim_start()));
        }
        let mut rest = text;
        let one = |rest: &mut &'a str| -> Option<Option<usize>> {
            let start = *rest;
            let mut line = None;
            let first = rest.chars().next();
            if first.is_some_and(|c| c.is_ascii_digit()) {
                let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
                line = Some(rest[..end].parse::<usize>().ok()?.saturating_sub(1));
                *rest = &rest[end..];
            } else if first == Some('.') {
                (line, *rest) = (Some(desk.number(desk.at)), &rest[1..]);
            } else if first == Some('$') {
                (line, *rest) = (Some(desk.number(desk.last_line())), &rest[1..]);
            } else if first == Some('\'') {
                let name = rest.chars().nth(1)?;
                (line, *rest) = (Some(desk.number((*self.marks.get(&name)?).min(desk.text.len()))), &rest[1 + name.len_utf8()..]);
            }
            while let Some(sign @ ('+' | '-')) = rest.chars().next() {
                let digits = rest[1..].find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len() - 1);
                let by: usize = if digits == 0 { 1 } else { rest[1..1 + digits].parse().ok()? };
                let base = line.unwrap_or(desk.number(desk.at));
                line = Some(if sign == '+' { base + by } else { base.saturating_sub(by) });
                *rest = &rest[1 + digits..];
            }
            Some(line.filter(|_| start.len() != rest.len()))
        };
        let from = one(&mut rest)?;
        let range = match rest.strip_prefix(',') {
            Some(more) => {
                rest = more;
                let here = desk.number(desk.at);
                let (a, b) = (from.unwrap_or(here), one(&mut rest)?.unwrap_or(here));
                Some(a.min(b)..a.max(b))
            }
            None => from.map(|n| n..n),
        };
        Some((range, rest.trim_start()))
    }

    fn substitute(&mut self, tail: &str, lines: Range<usize>, desk: &mut Desk) {
        // Without anything after it, `:s` does the last one again.
        let own = if tail.trim().is_empty() { self.registers.get(&'&').map(|r| r.0.clone()).unwrap_or_default() } else { tail.to_string() };
        let Some(mark) = own.chars().next().filter(|c| !c.is_alphanumeric()) else { return desk.host.push(Host::Say("Write it as :s/old/new/".into())) };
        self.registers.insert('&', (own.clone(), false));
        let parts = split_at_mark(&own[mark.len_utf8()..], mark);
        let (old, new, flags) = (parts.first().cloned().unwrap_or_default(), parts.get(1).cloned().unwrap_or_default(), parts.get(2).cloned().unwrap_or_default());
        let old = if old.is_empty() { self.search.as_ref().map_or(String::new(), |s| s.0.clone()) } else { old };
        let old = if flags.contains('i') { format!("{old}\\c") } else if flags.contains('I') { format!("{old}\\C") } else { old };
        let Some(find) = motion::exact(&old) else { return };
        let with = replacement(&new);
        let range = desk.line(lines.start)..desk.line_end(desk.line(lines.end));
        let (mut count, mut last, mut out) = (0, None, Vec::new());
        for line in desk.text[range.clone()].split('\n') {
            let hits = find.find_iter(line).count().min(if flags.contains('g') { usize::MAX } else { 1 });
            count += hits;
            if hits > 0 { last = Some(out.len()) }
            out.push(if flags.contains('g') { find.replace_all(line, with.as_str()).into_owned() } else { find.replace(line, with.as_str()).into_owned() });
        }
        self.search = Some((old.clone(), true));
        let Some(last) = last else { return desk.host.push(Host::Say(format!("{} is not there", old.trim_end_matches("\\c")))) };
        let before: usize = out[..last].iter().map(|l| l.len() + 1).sum();
        desk.replace(range.clone(), &out.join("\n"));
        desk.at = desk.first_word(range.start + before);
        if count > 1 { desk.host.push(Host::Say(format!("{count} replaced"))) }
    }

    fn global(&mut self, name: &str, tail: &str, lines: Range<usize>, desk: &mut Desk) {
        let not = name.starts_with('v') || tail.starts_with('!');
        let tail = tail.trim_start_matches('!');
        let Some(mark) = tail.chars().next() else { return };
        let parts = split_at_mark(&tail[mark.len_utf8()..], mark);
        let (Some(find), what) = (parts.first().and_then(|p| motion::exact(p)), parts.get(1).cloned().unwrap_or_default()) else { return };
        let range = desk.line(lines.start)..desk.after(desk.line_end(desk.line(lines.end)));
        let all: Vec<String> = desk.text[range.clone()].split_inclusive('\n').map(str::to_string).collect();
        let chosen = |l: &str| find.is_match(l.trim_end_matches('\n')) != not;
        let count = all.iter().filter(|l| chosen(l)).count();
        if count == 0 { return desk.host.push(Host::Say("No line matches".into())) }
        let new: String = match what.trim() {
            "d" | "delete" => all.iter().filter(|l| !chosen(l)).cloned().collect(),
            _ if what.starts_with('s') => {
                let Some(mark) = what.chars().nth(1) else { return };
                let own = split_at_mark(&what[1 + mark.len_utf8()..], mark);
                let Some(old) = own.first().and_then(|p| motion::exact(p)) else { return };
                let with = replacement(own.get(1).map_or("", |s| s));
                let every = own.get(2).is_some_and(|f| f.contains('g'));
                all.iter().map(|l| if !chosen(l) { l.clone() } else if every { old.replace_all(l, with.as_str()).into_owned() } else { old.replace(l, with.as_str()).into_owned() }).collect()
            }
            _ => return desk.host.push(Host::Say(":g works with d and s here".into())),
        };
        desk.replace(range.clone(), &new);
        desk.at = desk.first_word(range.start.min(desk.last_line()));
        desk.host.push(Host::Say(format!("{count} lines")));
    }
}

fn split_at_mark(text: &str, mark: char) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        let last = out.last_mut().unwrap();
        match c {
            '\\' => match chars.next() { Some(n) if n == mark => last.push(n), Some(n) => { last.push('\\'); last.push(n) } None => last.push('\\') },
            c if c == mark => out.push(String::new()),
            c => last.push(c),
        }
    }
    out
}

/// `\1` and `&` in the way the regular expressions here write them.
fn replacement(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '$' => out.push_str("$$"),
            '&' => out.push_str("${0}"),
            '\\' => match chars.next() { Some(d) if d.is_ascii_digit() => out.push_str(&format!("${{{d}}}")), Some('n' | 'r') => out.push('\n'), Some('t') => out.push('\t'), Some(n) => out.push(n), None => {} },
            c => out.push(c),
        }
    }
    out
}
