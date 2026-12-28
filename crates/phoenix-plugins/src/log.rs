//! Log Colours: terminal colour codes shown as colours instead of `^[[31m`, and levels and times told apart in logs
//! that have none.
use regex::Regex;
use std::ops::Range;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Color {
    /// 0 to 15, for the theme's terminal colours.
    Named(u8),
    Exact(u8, u8, u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Look {
    pub front: Option<Color>,
    pub back: Option<Color>,
    pub faint: bool,
    pub underline: bool,
    bold: bool,
    swapped: bool,
}

impl Look {
    fn shown(self) -> Self {
        // Bold brightens the eight plain colours, as terminals do.
        let front = match self.front { Some(Color::Named(n)) if self.bold && n < 8 => Some(Color::Named(n + 8)), f => f };
        if self.swapped { Self { front: self.back.or(Some(Color::Named(0))), back: front.or(Some(Color::Named(7))), ..self } } else { Self { front, ..self } }
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Line {
    /// Codes to leave out.
    pub hidden: Vec<Range<usize>>,
    pub looks: Vec<(Range<usize>, Look)>,
}

fn exact(n: u8) -> Color {
    match n {
        0..=15 => Color::Named(n),
        16..=231 => { let n = n - 16; let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 }; Color::Exact(level(n / 36), level(n / 6 % 6), level(n % 6)) }
        _ => { let v = 8 + (n - 232) * 10; Color::Exact(v, v, v) }
    }
}

fn apply(look: &mut Look, codes: &str) {
    let numbers: Vec<u8> = codes.split([';', ':']).map(|c| c.parse().unwrap_or(0)).collect();
    let mut i = 0;
    while i < numbers.len() {
        let long = |i: &mut usize| match numbers.get(*i + 1) {
            Some(5) => { *i += 2; numbers.get(*i).map(|n| exact(*n)) }
            Some(2) => { *i += 4; Some(Color::Exact(*numbers.get(*i - 2)?, *numbers.get(*i - 1)?, *numbers.get(*i)?)) }
            _ => None,
        };
        match numbers[i] {
            0 => *look = Look::default(),
            1 => look.bold = true,
            2 => look.faint = true,
            4 => look.underline = true,
            7 => look.swapped = true,
            22 => (look.bold, look.faint) = (false, false),
            24 => look.underline = false,
            27 => look.swapped = false,
            n @ 30..=37 => look.front = Some(Color::Named(n - 30)),
            n @ 90..=97 => look.front = Some(Color::Named(n - 82)),
            38 => look.front = long(&mut i),
            39 => look.front = None,
            n @ 40..=47 => look.back = Some(Color::Named(n - 40)),
            n @ 100..=107 => look.back = Some(Color::Named(n - 92)),
            48 => look.back = long(&mut i),
            49 => look.back = None,
            _ => {}
        }
        i += 1;
    }
}

fn codes() -> &'static Regex {
    static CODE: OnceLock<Regex> = OnceLock::new();
    // Colours, other terminal commands, and titles or links. The mark is a real escape character.
    CODE.get_or_init(|| Regex::new("\x1b(?:\\[([0-9;:]*)m|\\[[0-?]*[ -/]*[@-~]|\\][^\x07\x1b]*(?:\x07|\x1b\\\\)|[@-Z\\\\-_])").unwrap())
}

pub fn has_codes(text: &str) -> bool {
    text.contains("\x1b[")
}

/// `carry` is the look at the start of the line, and after it the one for the next.
pub fn line(text: &str, carry: &mut Look) -> Line {
    let mut out = Line::default();
    let mut from = 0;
    let push = |out: &mut Line, range: Range<usize>, look: &Look| if !range.is_empty() && *look != Look::default() { out.looks.push((range, look.shown())) };
    if text.contains('\x1b') {
        for found in codes().captures_iter(text) {
            let all = found.get(0).unwrap();
            push(&mut out, from..all.start(), carry);
            if let Some(code) = found.get(1) {
                apply(carry, code.as_str());
            }
            out.hidden.push(all.range());
            from = all.end();
        }
    }
    push(&mut out, from..text.len(), carry);
    out
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Part {
    Error,
    Warning,
    Info,
    Quiet,
}

/// Levels and times, for logs without colours of their own.
pub fn parts(text: &str) -> Vec<(Range<usize>, Part)> {
    static LEVEL: OnceLock<Regex> = OnceLock::new();
    static TIME: OnceLock<Regex> = OnceLock::new();
    let level = LEVEL.get_or_init(|| Regex::new(r#"\b(?:(FATAL|ERROR|ERR|SEVERE|CRITICAL|CRIT|PANIC|EMERG|ALERT)|(WARNING|WARN|WRN)|(INFO|INF|NOTICE)|(DEBUG|DBG|TRACE|TRC|VERBOSE|FINE))\b|"?\blevel"?\s*[=:]\s*"?(?:(fatal|error|panic|critical)|(warning|warn)|(info|notice)|(debug|trace))\b"#).unwrap());
    let time = TIME.get_or_init(|| Regex::new(r"^\W{0,2}(?:\d{4}[-/]\d\d[-/]\d\d[T ]?)?(?:\d\d:\d\d(?::\d\d(?:[.,]\d+)?)?)?(?:Z|[+-]\d\d:?\d\d)?\W?").unwrap());
    let mut out = Vec::new();
    if let Some(t) = time.find(text).filter(|t| t.len() >= 5 && t.as_str().contains(|c: char| c.is_ascii_digit())) {
        out.push((t.range(), Part::Quiet));
    }
    // Only near the start: further on it is a word of the message.
    let mut near = text.len().min(160);
    while !text.is_char_boundary(near) { near -= 1 }
    if let Some(found) = level.captures(&text[..near]) {
        let part = match (1..=8).find(|i| found.get(*i).is_some()).unwrap_or(4) % 4 { 1 => Part::Error, 2 => Part::Warning, 3 => Part::Info, _ => Part::Quiet };
        out.push((found.get(0).unwrap().range(), part));
    }
    out
}

pub fn is_log(name: &str) -> bool {
    let name = name.to_lowercase();
    name.ends_with(".log") || name.ends_with(".ans") || name.contains(".log.") || name.ends_with(".out")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_become_colours() {
        let mut carry = Look::default();
        let one = line("a \x1b[1;31mred\x1b[0m b \x1b[38;5;196mx\x1b[48;2;1;2;3my", &mut carry);
        assert_eq!(one.hidden, [2..9, 12..16, 19..30, 31..44]);
        assert_eq!((one.looks[0].0.clone(), one.looks[0].1.front), (9..12, Some(Color::Named(9))));
        assert_eq!(one.looks[1].1.front, Some(Color::Exact(255, 0, 0)));
        assert_eq!(one.looks[2].1.back, Some(Color::Exact(1, 2, 3)));
        // The next line goes on in the same colours until they are switched off.
        let two = line("still\x1b[m plain", &mut carry);
        assert_eq!((two.looks.len(), two.looks[0].0.clone()), (1, 0..5));
        assert_eq!(line("\x1b[2K\x1b]0;title\x07text", &mut Look::default()).hidden.len(), 2);
        assert_eq!(line("\x1b[7mx", &mut Look::default()).looks[0].1.back, Some(Color::Named(7)));
    }

    #[test]
    fn levels_without_codes() {
        let kinds = |t: &str| parts(t).into_iter().map(|p| (t[p.0].to_string(), p.1)).collect::<Vec<_>>();
        assert_eq!(kinds("2026-12-28 10:00:00.123 ERROR no error here"), [("2026-12-28 10:00:00.123 ".into(), Part::Quiet), ("ERROR".into(), Part::Error)]);
        assert_eq!(kinds("[10:00:00] WARN x")[1].1, Part::Warning);
        assert_eq!(kinds("{\"level\":\"info\",\"msg\":\"a\"}")[0].1, Part::Info);
        assert!(kinds("the error was mine").is_empty());
    }
}
