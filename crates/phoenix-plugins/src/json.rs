//! JSON that keeps what people wrote: the order of keys, the digits of numbers, comments when formatting.
pub mod tools;
pub mod types;
use std::ops::Range;

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Null,
    Bool(bool),
    /// As written, so `1.0` and large numbers survive.
    Number(String),
    Text(String),
    List(Vec<Node>),
    Map(Vec<(String, Range<usize>, Node)>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub kind: Kind,
    pub span: Range<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Token {
    Punct(u8),
    Text,
    Word,
    Comment,
}

/// (offset, what is wrong)
pub type Wrong = (usize, String);

fn tokens(text: &str) -> Result<Vec<(Token, Range<usize>)>, Wrong> {
    let bytes = text.as_bytes();
    let (mut out, mut i) = (Vec::new(), if text.starts_with('\u{feff}') { 3 } else { 0 });
    while i < bytes.len() {
        let start = i;
        let token = match bytes[i] {
            b' ' | b'\t' | b'\n' | b'\r' => {
                i += 1;
                continue;
            }
            c @ (b'{' | b'}' | b'[' | b']' | b',' | b':') => {
                i += 1;
                Token::Punct(c)
            }
            b'"' => {
                i += 1;
                loop {
                    match bytes.get(i) {
                        None | Some(b'\n') => return Err((start, "this text has no closing quote".into())),
                        Some(b'\\') => i += 2,
                        Some(b'"') => break,
                        _ => i += 1,
                    }
                }
                i += 1;
                Token::Text
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                i = text[i..].find('\n').map_or(bytes.len(), |n| i + n);
                Token::Comment
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i = text[i..].find("*/").map(|n| i + n + 2).ok_or((start, "this comment has no end".to_string()))?;
                Token::Comment
            }
            _ => {
                i += text[i..].find(|c: char| c.is_whitespace() || "{}[],:\"/".contains(c)).unwrap_or(text.len() - i).max(1);
                Token::Word
            }
        };
        out.push((token, start..i.min(bytes.len())));
    }
    Ok(out)
}

struct Parser<'a> {
    text: &'a str,
    tokens: Vec<(Token, Range<usize>)>,
    at: usize,
}

pub fn parse(text: &str) -> Result<Node, Wrong> {
    let mut all = parse_all(text)?;
    match all.len() {
        1 => Ok(all.remove(0)),
        0 => Err((0, "there is no JSON here".into())),
        _ => Err((all[1].span.start, "something follows the end".into())),
    }
}

/// Every value in the text, for JSON Lines as well.
pub fn parse_all(text: &str) -> Result<Vec<Node>, Wrong> {
    let tokens = tokens(text)?.into_iter().filter(|t| t.0 != Token::Comment).collect();
    let mut parser = Parser { text, tokens, at: 0 };
    let mut out = Vec::new();
    while parser.at < parser.tokens.len() {
        out.push(parser.value(0)?);
    }
    Ok(out)
}

impl Parser<'_> {
    fn peek(&self) -> Option<Token> {
        self.tokens.get(self.at).map(|t| t.0)
    }

    fn end(&self) -> usize {
        self.tokens.get(self.at).map_or(self.text.len(), |t| t.1.start)
    }

    fn value(&mut self, depth: usize) -> Result<Node, Wrong> {
        let Some((token, span)) = self.tokens.get(self.at).cloned() else { return Err((self.text.len(), "a value is missing".into())) };
        if depth > 200 {
            return Err((span.start, "this is nested too deeply".into()));
        }
        self.at += 1;
        let kind = match token {
            Token::Text => Kind::Text(unescape(&self.text[span.start + 1..span.end - 1]).ok_or((span.start, "this text has a broken escape".to_string()))?),
            Token::Word => match &self.text[span.clone()] {
                "null" => Kind::Null,
                "true" => Kind::Bool(true),
                "false" => Kind::Bool(false),
                word if is_number(word) => Kind::Number(word.to_string()),
                word => return Err((span.start, format!("{word} is not a JSON value"))),
            },
            Token::Punct(b'[') => {
                let mut list = Vec::new();
                while self.peek() != Some(Token::Punct(b']')) {
                    list.push(self.value(depth + 1)?);
                    self.comma(b']')?;
                }
                Kind::List(list)
            }
            Token::Punct(b'{') => {
                let mut map = Vec::new();
                while self.peek() != Some(Token::Punct(b'}')) {
                    let key = self.value(depth + 1)?;
                    let Kind::Text(name) = key.kind else { return Err((key.span.start, "a key must be text in double quotes".into())) };
                    if self.peek() != Some(Token::Punct(b':')) {
                        return Err((self.end(), "a colon is missing after the key".into()));
                    }
                    self.at += 1;
                    map.push((name, key.span, self.value(depth + 1)?));
                    self.comma(b'}')?;
                }
                Kind::Map(map)
            }
            Token::Punct(c) => return Err((span.start, format!("a value is missing before {}", c as char))),
            Token::Comment => unreachable!("left out before"),
        };
        if matches!(kind, Kind::List(_) | Kind::Map(_)) {
            self.at += 1;
        }
        let end = self.tokens[self.at - 1].1.end;
        Ok(Node { kind, span: span.start..end })
    }

    /// After an item: a comma, or the end. A comma before the end is let through.
    fn comma(&mut self, close: u8) -> Result<(), Wrong> {
        match self.peek() {
            Some(Token::Punct(b',')) => {
                self.at += 1;
                Ok(())
            }
            Some(Token::Punct(c)) if c == close => Ok(()),
            None => Err((self.text.len(), format!("{} is missing at the end", close as char))),
            _ => Err((self.end(), "a comma is missing before this".into())),
        }
    }
}

fn is_number(word: &str) -> bool {
    let digits = word.strip_prefix('-').unwrap_or(word);
    digits.starts_with(|c: char| c.is_ascii_digit()) && word.parse::<f64>().is_ok() && (digits.len() == 1 || !digits.starts_with('0') || !digits.as_bytes()[1].is_ascii_digit())
}

pub fn unescape(text: &str) -> Option<String> {
    if !text.contains('\\') {
        return Some(text.to_string());
    }
    serde_json::from_str(&format!("\"{}\"", text.replace('\t', "\\t"))).ok()
}

pub fn quote(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

/// Lays JSON out again. Works on tokens, so comments, numbers and escapes stay as they were written.
pub fn format(text: &str, indent: &str) -> Result<String, Wrong> {
    parse_all(text)?;
    let tokens = tokens(text)?;
    let (mut out, mut depth) = (String::with_capacity(text.len() * 2), 0usize);
    let line = |out: &mut String, depth: usize| {
        out.push('\n');
        out.extend(std::iter::repeat_n(indent, depth));
    };
    for (i, (token, span)) in tokens.iter().enumerate() {
        let before = i.checked_sub(1).map(|b| &tokens[b]);
        let after = |c: &[u8]| matches!(before, Some((Token::Punct(p), _)) if c.contains(p));
        let own = &text[span.clone()];
        match token {
            Token::Punct(c @ (b'}' | b']')) => {
                depth = depth.saturating_sub(1);
                if !after(if *c == b'}' { b"{" } else { b"[" }) {
                    line(&mut out, depth);
                }
                out.push_str(own);
            }
            Token::Punct(b',') => out.push(','),
            Token::Punct(b':') => out.push_str(": "),
            _ => {
                let comment_beside = *token == Token::Comment && before.is_some_and(|b| !text[b.1.end..span.start].contains('\n'));
                if comment_beside {
                    out.push(' ');
                } else if before.is_some() && !after(b":") {
                    line(&mut out, depth);
                }
                out.push_str(own);
                if matches!(token, Token::Punct(b'{' | b'[')) {
                    depth += 1;
                }
            }
        }
    }
    if text.ends_with('\n') {
        out.push('\n');
    }
    Ok(out)
}

pub fn has_comments(text: &str) -> bool {
    tokens(text).is_ok_and(|t| t.iter().any(|t| t.0 == Token::Comment))
}

pub fn minify(text: &str) -> Result<String, Wrong> {
    let all = parse_all(text)?;
    Ok(all.iter().map(|n| write(n, text)).collect::<Vec<_>>().join("\n"))
}

/// On one line, with numbers as written in `source`.
pub fn write(node: &Node, source: &str) -> String {
    match &node.kind {
        Kind::Null => "null".into(),
        Kind::Bool(b) => b.to_string(),
        Kind::Number(n) => n.clone(),
        Kind::Text(t) => source.get(node.span.clone()).filter(|s| s.starts_with('"')).map_or_else(|| quote(t), str::to_string),
        Kind::List(l) => format!("[{}]", l.iter().map(|n| write(n, source)).collect::<Vec<_>>().join(",")),
        Kind::Map(m) => format!("{{{}}}", m.iter().map(|(k, _, v)| format!("{}:{}", quote(k), write(v, source))).collect::<Vec<_>>().join(",")),
    }
}

pub fn sort_keys(node: &mut Node) {
    match &mut node.kind {
        Kind::List(l) => l.iter_mut().for_each(sort_keys),
        Kind::Map(m) => {
            m.sort_by(|a, b| a.0.cmp(&b.0));
            m.iter_mut().for_each(|e| sort_keys(&mut e.2));
        }
        _ => {}
    }
}

fn step(name: &str) -> String {
    let plain = !name.is_empty() && !name.starts_with(|c: char| c.is_ascii_digit()) && name.chars().all(|c| c.is_alphanumeric() || c == '_');
    if plain { format!(".{name}") } else { format!("['{}']", name.replace('\'', "\\'")) }
}

/// The way to the value at an offset, such as `$.items[2].price`.
pub fn path_at(root: &Node, at: usize) -> String {
    let (mut path, mut node) = ("$".to_string(), root);
    loop {
        let next = match &node.kind {
            Kind::List(l) => l.iter().enumerate().find(|(_, n)| n.span.start <= at && at <= n.span.end).map(|(i, n)| (format!("[{i}]"), n)),
            Kind::Map(m) => m.iter().find(|(_, key, n)| key.start <= at && at <= n.span.end).map(|(k, _, n)| (step(k), n)),
            _ => None,
        };
        let Some((more, inner)) = next else { return path };
        path.push_str(&more);
        node = inner;
    }
}

/// JSONPath: `$.a.b`, `[0]`, `[-1]`, `[1:3]`, `[*]`, `..name`, `['a b']`, `[?(@.price > 10)]`. Gives (path, value).
pub fn query<'a>(root: &'a Node, path: &str) -> Result<Vec<(String, &'a Node)>, String> {
    let mut found = vec![("$".to_string(), root)];
    let mut rest = path.trim();
    rest = rest.strip_prefix('$').unwrap_or(rest);
    while !rest.is_empty() {
        let deep = rest.starts_with("..");
        if deep {
            rest = &rest[2..];
            found = found.into_iter().flat_map(|(p, n)| { let mut all = Vec::new(); descend(p, n, &mut all); all }).collect();
        } else {
            rest = rest.strip_prefix('.').unwrap_or(rest);
        }
        if let Some(inner) = rest.strip_prefix('[') {
            let end = closing(inner).ok_or("a ] is missing")?;
            let what = inner[..end].trim();
            rest = &inner[end + 1..];
            found = found.into_iter().map(|f| choose(f, what)).collect::<Result<Vec<_>, _>>()?.concat();
        } else {
            let end = rest.find(['.', '[']).unwrap_or(rest.len());
            let name = &rest[..end];
            if name.is_empty() {
                return Err("a name is missing".into());
            }
            rest = &rest[end..];
            found = found.into_iter().flat_map(|f| named(f, name)).collect();
        }
    }
    Ok(found)
}

fn closing(text: &str) -> Option<usize> {
    let (mut depth, mut quote) = (0, None);
    for (i, c) in text.char_indices() {
        match (quote, c) {
            (Some(q), _) if q == c => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '[' | '(') => depth += 1,
            (None, ')') => depth -= 1,
            (None, ']') if depth == 0 => return Some(i),
            (None, ']') => depth -= 1,
            _ => {}
        }
    }
    None
}

fn descend<'a>(path: String, node: &'a Node, out: &mut Vec<(String, &'a Node)>) {
    let inner = named((path.clone(), node), "*");
    out.push((path, node));
    inner.into_iter().for_each(|(p, n)| descend(p, n, out));
}

fn named<'a>((path, node): (String, &'a Node), name: &str) -> Vec<(String, &'a Node)> {
    match &node.kind {
        Kind::Map(m) => m.iter().filter(|e| name == "*" || e.0 == name).map(|(k, _, v)| (format!("{path}{}", step(k)), v)).collect(),
        Kind::List(l) if name == "*" => l.iter().enumerate().map(|(i, v)| (format!("{path}[{i}]"), v)).collect(),
        _ => Vec::new(),
    }
}

fn choose<'a>(found: (String, &'a Node), what: &str) -> Result<Vec<(String, &'a Node)>, String> {
    if what == "*" {
        return Ok(named(found, "*"));
    }
    if let Some(name) = what.strip_prefix(['\'', '"']) {
        return Ok(named(found, name.trim_end_matches(['\'', '"'])));
    }
    if let Some(test) = what.strip_prefix('?') {
        let test = test.trim();
        let test = test.strip_prefix('(').and_then(|t| t.strip_suffix(')')).unwrap_or(test);
        let mut out = Vec::new();
        for item in named(found, "*") {
            if holds(item.1, test)? {
                out.push(item);
            }
        }
        return Ok(out);
    }
    let (path, Kind::List(list)) = (&found.0, &found.1.kind) else { return Ok(Vec::new()) };
    let place = |t: &str, or: i64| if t.trim().is_empty() { Ok(or) } else { t.trim().parse::<i64>().map_err(|_| format!("[{what}] is not understood")) };
    let len = list.len() as i64;
    let real = |i: i64| if i < 0 { (len + i).max(0) } else { i.min(len) };
    let range = match what.split_once(':') {
        Some((from, to)) => real(place(from, 0)?)..real(place(to, len)?),
        None => {
            let i = place(what, 0)?;
            let i = if i < 0 { len + i } else { i };
            if i < 0 || i >= len {
                return Ok(Vec::new());
            }
            i..i + 1
        }
    };
    Ok(range.map(|i| (format!("{path}[{i}]"), &list[i as usize])).collect())
}

fn holds(item: &Node, test: &str) -> Result<bool, String> {
    if let Some((a, b)) = test.split_once("&&") {
        return Ok(holds(item, a.trim())? && holds(item, b.trim())?);
    }
    let sign = ["==", "!=", "<=", ">=", "<", ">"].into_iter().filter_map(|s| test.find(s).map(|at| (at, s))).min_by_key(|(at, s)| (*at, usize::MAX - s.len()));
    let left = sign.map_or(test, |(at, _)| &test[..at]).trim();
    let left = left.strip_prefix('@').ok_or("a test starts with @, as in @.price > 10")?;
    let value = query(item, left)?.first().map(|f| f.1);
    let Some((at, sign)) = sign else { return Ok(value.is_some_and(|v| !matches!(v.kind, Kind::Null | Kind::Bool(false)))) };
    let right = test[at + sign.len()..].trim().replace('\'', "\"");
    let right = parse(&right).map_err(|e| e.1)?;
    let Some(value) = value else { return Ok(sign == "!=") };
    let order = match (&value.kind, &right.kind) {
        (Kind::Number(a), Kind::Number(b)) => a.parse::<f64>().ok().partial_cmp(&b.parse::<f64>().ok()),
        (Kind::Text(a), Kind::Text(b)) => Some(a.cmp(b)),
        (a, b) => (a == b).then_some(std::cmp::Ordering::Equal),
    };
    Ok(match (sign, order) {
        ("==", o) => o.is_some_and(|o| o.is_eq()),
        ("!=", o) => !o.is_some_and(|o| o.is_eq()),
        ("<", Some(o)) => o.is_lt(),
        (">", Some(o)) => o.is_gt(),
        ("<=", Some(o)) => o.is_le(),
        (">=", Some(o)) => o.is_ge(),
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting_changes_only_space() {
        let source = "{\"b\":1.0,\"a\":[1,2,{}], // why\n\"n\":12345678901234567890,\"t\":\"\\u00e9\",\"e\":[]}";
        let laid = format(source, "  ").unwrap();
        assert_eq!(laid, "{\n  \"b\": 1.0,\n  \"a\": [\n    1,\n    2,\n    {}\n  ], // why\n  \"n\": 12345678901234567890,\n  \"t\": \"\\u00e9\",\n  \"e\": []\n}");
        assert_eq!(format(&laid, "  ").unwrap(), laid);
        assert_eq!(minify(&laid).unwrap(), "{\"b\":1.0,\"a\":[1,2,{}],\"n\":12345678901234567890,\"t\":\"\\u00e9\",\"e\":[]}");
        assert_eq!(format("{\"a\":1}\n{\"a\":2}\n", " ").unwrap(), "{\n \"a\": 1\n}\n{\n \"a\": 2\n}\n");
    }

    #[test]
    fn says_what_is_wrong_and_where() {
        for (text, at) in [("{\"a\" 1}", 5), ("[1 2]", 3), ("{a:1}", 1), ("[1,", 3), ("{\"a\":}", 5), ("[01]", 1), ("\"open", 0)] {
            assert_eq!(parse(text).unwrap_err().0, at, "{text}");
        }
    }

    #[test]
    fn finds_its_way() {
        let text = r#"{"store":{"books":[{"t":"A","price":8},{"t":"B","price":12,"x y":1}],"open":true}}"#;
        let root = parse(text).unwrap();
        assert_eq!(path_at(&root, text.find("12").unwrap()), "$.store.books[1].price");
        assert_eq!(path_at(&root, text.find("x y").unwrap()), "$.store.books[1]['x y']");
        let all = |q: &str| query(&root, q).unwrap().iter().map(|(p, n)| format!("{p}={}", write(n, text))).collect::<Vec<_>>();
        assert_eq!(all("$.store.books[*].t"), ["$.store.books[0].t=\"A\"", "$.store.books[1].t=\"B\""]);
        assert_eq!(all("$..price"), ["$.store.books[0].price=8", "$.store.books[1].price=12"]);
        assert_eq!(all("$.store.books[?(@.price > 10)].t"), ["$.store.books[1].t=\"B\""]);
        assert_eq!(all("$.store.books[?(@.price <= 8 && @.t == 'A')].t"), ["$.store.books[0].t=\"A\""]);
        assert_eq!(all("store.books[-1]['x y']"), ["$.store.books[1]['x y']=1"]);
        assert_eq!(all("$.store.books[0:1].price"), ["$.store.books[0].price=8"]);
        assert!(all("$.nothing").is_empty() && query(&root, "$.a[").is_err());
    }
}
