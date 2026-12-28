//! Syntax errors without a language server: the same for every language, for one file or a whole project.
//!
//! JSON, YAML, TOML and XML have exact rules, so their own parsers speak. For everything else the syntax tree says
//! where it broke, and brackets that do not pair explain most of it.
use crate::lsp::{Diagnostic, Position, Severity};
use crate::pack::{Loaded, Registry};
use crate::syntax;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use tree_sitter::{Node, Tree};

pub const SOURCE: &str = "syntax";
/// Beyond this the first mistakes only repeat themselves.
const MOST: usize = 8;
/// Generated files; nobody reads problems in them.
const LARGEST: usize = 2 << 20;

struct Found<'a> {
    text: &'a str,
    starts: Vec<usize>,
    out: Vec<Diagnostic>,
}

impl<'a> Found<'a> {
    fn new(text: &'a str) -> Self {
        Self { text, starts: std::iter::once(0).chain(memchr::memchr_iter(b'\n', text.as_bytes()).map(|i| i + 1)).collect(), out: Vec::new() }
    }

    fn position(&self, at: usize) -> Position {
        let line = self.starts.partition_point(|s| *s <= at) - 1;
        Position { line: line as u32, column: (at - self.starts[line]) as u32 }
    }

    fn line(&self, line: usize) -> &'a str {
        let end = self.starts.get(line + 1).map_or(self.text.len(), |n| n - 1);
        &self.text[self.starts[line].min(end)..end]
    }

    fn add(&mut self, from: usize, to: usize, severity: Severity, message: String) {
        let from = crate::lsp::floor_boundary(self.text, from.min(self.text.len()));
        let to = crate::lsp::floor_boundary(self.text, to.clamp(from, self.text.len()));
        let (start, mut end) = (self.position(from), self.position(to));
        if end.line > start.line {
            end = Position { line: start.line, column: self.line(start.line as usize).len() as u32 };
        }
        // One mistake per line: the rest usually follow from it.
        if self.out.len() < MOST && !self.out.iter().any(|d| d.start.line == start.line) {
            self.out.push(Diagnostic { start, end, severity, message, source: SOURCE.into(), unused: false, raw: serde_json::Value::Null });
        }
    }

    /// Lines and columns from 1, as parsers count, the column in characters.
    fn add_at(&mut self, line: usize, column: usize, message: String) {
        let line = line.clamp(1, self.starts.len()) - 1;
        let text = self.line(line);
        let from = text.char_indices().nth(column.saturating_sub(1)).map_or(text.len(), |c| c.0);
        let start = self.starts[line];
        // At the end of a line there is nothing to underline, so what stands before it is.
        let from = if from >= text.trim_end().len() { text.trim_end().char_indices().next_back().map_or(0, |c| c.0) } else { from };
        let len = text[from..].find(|c: char| c.is_whitespace() || ",:{}[]<>".contains(c)).filter(|n| *n > 0).unwrap_or(1);
        self.add(start + from, start + from + len, Severity::Error, message);
    }
}

/// Everything wrong with the syntax of one text.
pub fn check(pack: &Loaded, tree: &Tree, text: &str, path: Option<&Path>) -> Vec<Diagnostic> {
    if text.len() > LARGEST || text.trim().is_empty() {
        return Vec::new();
    }
    let mut found = Found::new(text);
    let head = &text[..crate::lsp::floor_boundary(text, 400)];
    let name = path.and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    match pack.manifest.id.as_str() {
        "json" if !allows_comments(&name, path) => json(&mut found, tree),
        "yaml" => yaml(&mut found),
        "toml" => toml_file(&mut found),
        "xml" => xml(&mut found),
        "gomod" => go_mod(&mut found),
        // Not the language of the pack, only close to it.
        "shell" if name.ends_with("zsh") || name.ends_with("zshrc") || head.starts_with("#!/bin/zsh") => return Vec::new(),
        "javascript" if head.contains("@flow") => {}
        _ if is_template(text) && tree.root_node().has_error() => {}
        _ => match pack.manifest.syntax.as_str() {
            "off" => {}
            // For grammars that are only close to the language, such as C before its macros are expanded.
            "brackets" => { brackets(&mut found, tree); }
            _ if tree.root_node().has_error() => {
                if !brackets(&mut found, tree) {
                    broken(&mut found, tree.root_node(), 0);
                }
            }
            _ => {}
        },
    }
    if let (Some(confirm), true) = (&pack.manifest.confirm, tree.root_node().has_error())
        && let Some(said) = ask(confirm, text)
    {
        found.out.clear();
        for (line, column, message) in said {
            found.add_at(line, column, message);
        }
    }
    found.out.sort_by_key(|d| d.start);
    found.out
}

/// Parses and checks. For files that are not open.
pub fn check_text(packs: &Registry, path: &Path, text: &str) -> Vec<Diagnostic> {
    let Some(pack) = packs.for_path(path).filter(|m| (m.syntax != "off" || m.confirm.is_some()) && text.len() <= LARGEST).and_then(|m| packs.load(&m.id)) else { return Vec::new() };
    syntax::parse(&pack, text, None).map(|tree| check(&pack, &tree, text, Some(path))).unwrap_or_default()
}

/// Checks many files on a few threads. Files that cannot be read as text are left out.
pub fn check_files(packs: &Registry, files: &[PathBuf], stop: &AtomicBool) -> Vec<(PathBuf, Vec<Diagnostic>)> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut all: Vec<_> = std::thread::scope(|scope| {
        let work: Vec<_> = (0..crate::index::worker_count().min(files.len().max(1)))
            .map(|_| {
                scope.spawn(|| {
                    crate::index::background_priority();
                    let mut out = Vec::new();
                    while let Some(path) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                        if packs.for_path(path).is_none() || std::fs::metadata(path).map_or(true, |m| m.len() as usize > LARGEST) {
                            continue;
                        }
                        if let Ok(text) = std::fs::read_to_string(path) {
                            out.push((path.clone(), check_text(packs, path, &text.replace("\r\n", "\n"))));
                        }
                    }
                    out
                })
            })
            .collect();
        work.into_iter().flat_map(|w| w.join().unwrap_or_default()).collect()
    });
    all.sort_by(|a, b| a.0.cmp(&b.0));
    all
}

/// What the language's own parser says: (line, column, message). None when it is not here or does not answer.
fn ask(confirm: &crate::pack::Confirm, text: &str) -> Option<Vec<(usize, usize, String)>> {
    use std::io::{Read, Write};
    let (program, args) = confirm.command.split_first()?;
    let pattern = regex::Regex::new(&confirm.pattern).ok()?;
    let mut child = std::process::Command::new(crate::paths::which(program)?).args(args).env("LC_ALL", "C").env("PATH", crate::paths::child_path())
        .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped()).spawn().ok()?;
    let (mut input, mut output) = (child.stdin.take()?, child.stderr.take()?);
    let said = std::thread::scope(|scope| {
        scope.spawn(move || { let _ = input.write_all(text.as_bytes()); });
        let mut said = String::new();
        output.read_to_string(&mut said).map(|_| said)
    });
    let status = child.wait().ok()?;
    if status.success() {
        return Some(Vec::new());
    }
    let mut seen = std::collections::HashSet::new();
    let found: Vec<_> = said.ok()?.lines().filter_map(|l| {
        let c = pattern.captures(l)?;
        let line = c.name("line")?.as_str().parse().ok()?;
        let column = c.name("column").and_then(|c| c.as_str().parse().ok()).unwrap_or(1);
        seen.insert(line).then(|| (line, column, c.name("message").map_or("Syntax error", |m| m.as_str()).to_string()))
    }).collect();
    (!found.is_empty()).then_some(found)
}

fn shown(text: &str) -> String {
    let line = text.trim().lines().next().unwrap_or_default().trim_end();
    if line.chars().count() > 32 { format!("{}…", line.chars().take(30).collect::<String>()) } else { line.to_string() }
}

// ---------------------------------------------------------------- the syntax tree

/// Brackets without a partner. True when there were any.
fn brackets(found: &mut Found, tree: &Tree) -> bool {
    struct Open {
        at: usize,
        sign: u8,
        indent: usize,
    }
    let text = found.text.as_bytes();
    let indent = |found: &Found, at: usize| { let line = found.line(found.position(at).line as usize); line.len() - line.trim_start().len() };
    let leads = |found: &Found, at: usize| { let p = found.position(at); found.line(p.line as usize)[..p.column as usize].trim().is_empty() };
    let mut open: Vec<Open> = Vec::new();
    let mut suspect: Option<usize> = None;
    let mut lonely = Vec::new();
    for (at, _) in syntax::brackets(tree) {
        let Some(sign) = text.get(at).copied() else { continue };
        if b"([{".contains(&sign) {
            open.push(Open { at, sign, indent: indent(found, at) });
            continue;
        }
        let partner = match sign { b')' => b'(', b']' => b'[', _ => b'{' };
        match open.iter().rposition(|o| o.sign == partner) {
            Some(i) => {
                // A closer that stands further left than the line of its opener belongs to a block outside it, so
                // that opener is the one somebody forgot.
                if suspect.is_none() && leads(found, at) && indent(found, at) < open[i].indent {
                    suspect = Some(open[i].at);
                }
                // What was opened inside and is still open was forgotten too.
                lonely.extend(open.drain(i..).skip(1).map(|o| o.at));
            }
            None => lonely.push(at),
        }
    }
    let outer: Vec<usize> = open.iter().map(|o| o.at).collect();
    if let (Some(at), false) = (suspect, outer.is_empty()) {
        lonely.push(at);
        lonely.extend(outer.into_iter().skip(1));
    } else {
        lonely.extend(outer);
    }
    lonely.sort_unstable();
    let any = !lonely.is_empty();
    for at in lonely {
        let sign = text[at] as char;
        let what = if "([{".contains(sign) { format!("{sign} is never closed") } else { format!("{sign} closes nothing") };
        found.add(at, at + 1, Severity::Error, what);
    }
    any
}

/// Walks to the places where the parser gave up.
fn broken(found: &mut Found, node: Node, depth: usize) {
    if found.out.len() >= MOST || depth > 300 {
        return;
    }
    if node.is_missing() {
        // It belongs right after what stands before it, not at the start of the next line.
        let at = found.text[..node.start_byte()].trim_end().len();
        let kind = node.kind();
        let what = if node.is_named() { kind.replace('_', " ") } else { kind.to_string() };
        let from = found.text[..at].char_indices().next_back().map_or(0, |c| c.0);
        return found.add(from, at, Severity::Error, if what.trim().is_empty() { "This is not finished".into() } else { format!("{what} is missing here") });
    }
    let mut cursor = node.walk();
    let inner: Vec<Node> = node.children(&mut cursor).filter(|n| n.has_error() || n.is_missing()).collect();
    if !inner.is_empty() {
        for child in inner {
            broken(found, child, depth + 1);
        }
        return;
    }
    if node.is_error() {
        let range = node.byte_range();
        let piece = &found.text[range.clone()];
        // A bare & between tags is what browsers accept, and grammars do not.
        if piece.starts_with('&') {
            return;
        }
        let start = range.start + piece.len() - piece.trim_start().len();
        // A long stretch that did not fit says little; where it began says more.
        found.add(start, range.end, Severity::Error, format!("Syntax error at {}", shown(piece)));
    }
}

// ---------------------------------------------------------------- exact formats

/// Files that are JSON with comments by habit.
fn allows_comments(name: &str, path: Option<&Path>) -> bool {
    name.ends_with(".jsonc")
        || name.ends_with("rc.json")
        || (name.starts_with("tsconfig") || name.starts_with("jsconfig"))
        || ["devcontainer.json", "language-configuration.json", "turbo.json", "api-extractor.json", "deno.json", "wrangler.json", "bun.lock"].contains(&name)
        || path.is_some_and(|p| p.components().any(|c| [".vscode", ".zed", ".devcontainer", ".cursor"].contains(&c.as_os_str().to_string_lossy().as_ref())))
}

fn json(found: &mut Found, tree: &Tree) {
    if let Err(error) = serde_json::from_str::<serde::de::IgnoredAny>(found.text) {
        // Several values one after another are a format of their own.
        if error.to_string().starts_with("trailing characters") && serde_json::Deserializer::from_str(found.text).into_iter::<serde_json::Map<String, serde_json::Value>>().all(|v| v.is_ok()) {
            return;
        }
        let text = error.to_string();
        let message = text.split(" at line ").next().unwrap_or(&text);
        let message = match message {
            "key must be a string" => "A name must be in double quotes".to_string(),
            "trailing characters" => "Nothing may follow the end of the value".into(),
            m if m.starts_with("EOF") => "The file ends before everything is closed".into(),
            m => { let mut c = m.replace('`', ""); if let Some(first) = c.get_mut(0..1) { first.make_ascii_uppercase() } c }
        };
        let (line, column) = (error.line(), error.column());
        // Said of the bracket, but it is the comma before it that has to go.
        let at = found.starts[line.clamp(1, found.starts.len()) - 1] + column.saturating_sub(1);
        let before = found.text[..crate::lsp::floor_boundary(found.text, at)].trim_end();
        if before.ends_with(',') && found.text[at.min(found.text.len())..].starts_with(['}', ']']) {
            return found.add(before.len() - 1, before.len(), Severity::Error, "The last entry must not end with a comma".into());
        }
        // serde counts bytes.
        let text = found.line(line.clamp(1, found.starts.len()) - 1);
        let column = text[..crate::lsp::floor_boundary(text, column)].chars().count();
        return found.add_at(line, column.max(1), message);
    }
    twice(found, tree.root_node());
}

/// Two entries with one name: the first is lost without a word.
fn twice(found: &mut Found, root: Node) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let mut cursor = node.walk();
        let children: Vec<Node> = node.named_children(&mut cursor).collect();
        if node.kind() == "object" {
            let mut seen = std::collections::HashMap::new();
            for key in children.iter().filter_map(|c| c.child_by_field_name("key")) {
                let name = &found.text[key.byte_range()];
                if let Some(first) = seen.insert(name, key.start_position().row + 1) {
                    let range = key.byte_range();
                    found.add(range.start, range.end, Severity::Warning, format!("{name} is on line {first} already, and only the last one counts"));
                }
            }
        }
        stack.extend(children);
    }
}

/// Templates for Helm, Jinja and the like only become YAML once they are filled in.
fn is_template(text: &str) -> bool {
    text.contains("{%") || text.contains("<%") || text.match_indices("{{").any(|(i, _)| !text[..i].ends_with('$'))
}

fn yaml(found: &mut Found) {
    struct Nothing;
    impl yaml_rust2::parser::MarkedEventReceiver for Nothing {
        fn on_event(&mut self, _: yaml_rust2::Event, _: yaml_rust2::scanner::Marker) {}
    }
    let text = found.text;
    // The usual reason, and parsers explain it badly.
    for (i, line) in text.lines().enumerate() {
        let blank = line.len() - line.trim_start().len();
        if line[..blank].contains('\t') && !line.trim().is_empty() && !line.trim_start().starts_with('#') {
            if yaml_rust2::parser::Parser::new_from_str(text).load(&mut Nothing, true).is_err() && !is_template(text) {
                let from = found.starts[i];
                found.add(from, from + blank, Severity::Error, "YAML is indented with spaces, not tabs".into());
            }
            return;
        }
    }
    if let Err(error) = yaml_rust2::parser::Parser::new_from_str(text).load(&mut Nothing, true) {
        if is_template(text) {
            return;
        }
        let mut message = error.info().to_string();
        if let Some(first) = message.get_mut(0..1) {
            first.make_ascii_uppercase();
        }
        found.add_at(error.marker().line(), error.marker().col() + 1, message);
    }
}

fn toml_file(found: &mut Found) {
    if let Err(error) = toml::from_str::<toml::Table>(found.text) {
        let span = error.span().unwrap_or(0..0);
        let mut message = error.message().replace('`', "").replace('\n', ", ");
        if let Some(first) = message.get_mut(0..1) {
            first.make_ascii_uppercase();
        }
        found.add(span.start, span.end.max(span.start + 1), Severity::Error, message);
    }
}

/// Go adds words to this file faster than grammars follow.
fn go_mod(found: &mut Found) {
    const WORDS: [&str; 10] = ["module", "go", "toolchain", "godebug", "require", "exclude", "replace", "retract", "tool", "ignore"];
    let mut block: Option<(&str, usize)> = None;
    let mut at = 0;
    for line in found.text.split('\n') {
        let start = at + line.len() - line.trim_start().len();
        at += line.len() + 1;
        let text = line.split("//").next().unwrap_or_default().trim();
        let (first, rest) = text.split_once(char::is_whitespace).map_or((text, ""), |(a, b)| (a, b.trim()));
        if text.is_empty() {
            continue;
        }
        if text == ")" {
            if block.take().is_none() {
                found.add(start, start + 1, Severity::Error, ") closes nothing".into());
            }
            continue;
        }
        let (word, rest) = match block {
            Some((word, _)) => (word, text),
            None if !WORDS.contains(&first) => {
                found.add(start, start + first.len(), Severity::Error, format!("go.mod has no directive called {}", shown(first)));
                continue;
            }
            None if rest == "(" => {
                block = Some((first, start));
                continue;
            }
            None => (first, rest),
        };
        let parts: Vec<&str> = rest.split_whitespace().collect();
        let wrong = match word {
            "require" | "exclude" if parts.len() != 2 || !parts[1].trim_matches('"').starts_with('v') => Some("This needs a module and its version, such as v1.2.3"),
            "replace" if !parts.contains(&"=>") => Some("This needs => and what to use instead"),
            "module" | "go" | "toolchain" if parts.len() != 1 => Some("This takes exactly one value"),
            _ => None,
        };
        if let Some(wrong) = wrong {
            found.add(start, start + text.len(), Severity::Error, wrong.into());
        }
    }
    if let Some((word, from)) = block {
        found.add(from, from + word.len(), Severity::Error, format!("The ( after {word} is never closed"));
    }
}

/// Whether tags pair. What the tags mean is not looked at.
fn xml(found: &mut Found) {
    let text = found.text;
    let mut open: Vec<(&str, usize)> = Vec::new();
    let mut at = 0;
    while let Some(next) = text[at..].find('<').map(|i| at + i) {
        let rest = &text[next..];
        let skip = [("<!--", "-->"), (concat!("<![", "CDATA["), concat!("]", "]>")), ("<?", "?>")].into_iter().find(|(start, _)| rest.starts_with(start));
        if let Some((start, end)) = skip {
            match rest[start.len()..].find(end) {
                Some(i) => at = next + start.len() + i + end.len(),
                None => return found.add(next, next + start.len(), Severity::Error, format!("{start} is never closed with {end}")),
            }
            continue;
        }
        // The end of the tag, past any > inside quotes or inside the brackets of a DOCTYPE.
        let (mut quote, mut inner, mut end) = (None, 0, None);
        for (i, c) in rest.char_indices().skip(1) {
            match (quote, c) {
                (Some(q), c) if q == c => quote = None,
                (Some(_), _) => {}
                (None, '"' | '\'') if !rest.starts_with("</") => quote = Some(c),
                (None, '[') => inner += 1,
                (None, ']') => inner -= 1,
                (None, '<') if inner == 0 => break,
                (None, '>') if inner <= 0 => { end = Some(i); break }
                _ => {}
            }
        }
        let Some(end) = end else {
            let line = rest.lines().next().unwrap_or("<").len();
            return found.add(next, next + line, Severity::Error, format!("{} is never closed with >", shown(rest)));
        };
        let tag = &rest[1..end];
        at = next + end + 1;
        if tag.starts_with('!') {
            continue;
        }
        if let Some(closing) = tag.strip_prefix('/') {
            let closing = closing.trim();
            match open.pop() {
                Some((name, _)) if name == closing => {}
                Some((name, from)) => {
                    let line = found.position(from).line + 1;
                    return found.add(next, at, Severity::Error, format!("</{closing}> closes <{name}> from line {line}"));
                }
                None => return found.add(next, at, Severity::Error, format!("</{closing}> closes nothing")),
            }
        } else if !tag.trim_end().ends_with('/') {
            let name = tag.split(|c: char| c.is_whitespace()).next().unwrap_or_default();
            if name.is_empty() {
                return found.add(next, at, Severity::Error, "< must be written as &lt; here".into());
            }
            open.push((name, next));
        }
    }
    if let Some((name, from)) = open.pop() {
        found.add(from, from + name.len() + 1, Severity::Error, format!("<{name}> is never closed"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str, check: impl Fn(&mut Found)) -> Vec<(u32, u32, String)> {
        let mut found = Found::new(text);
        check(&mut found);
        found.out.into_iter().map(|d| (d.start.line + 1, d.start.column + 1, d.message)).collect()
    }

    #[test]
    fn exact_formats_say_where_and_why() {
        assert!(plain("a: 1\nb: [1, 2]\n---\nc: ${{ x }}\n", yaml).is_empty());
        assert_eq!(plain("a:\n\t- 1\n", yaml), [(2, 1, "YAML is indented with spaces, not tabs".to_string())]);
        assert_eq!(plain("a: [1, 2\nb: 3\n", yaml).len(), 1);
        assert!(plain("{{- if .Values.x }}\na: 1\n{{- end }}\n", yaml).is_empty(), "a template is not YAML yet");
        assert_eq!(plain("a = 1\na = 2\n", toml_file)[0].0, 2);
        assert!(plain("a = 1\n[b]\nc = [1, 2]\n", toml_file).is_empty());
        let raw = format!("<?xml version=\"1.0\"?>\n<!DOCTYPE a [<!ENTITY b \"c\">]>\n<a x='1>2'><b/><!-- <c> --><![{}[<d>]{}></a>\n", "CDATA", "]");
        assert!(plain(&raw, xml).is_empty());
        assert_eq!(plain("<a>\n  <b>\n</a>\n", xml), [(3, 1, "</a> closes <b> from line 2".to_string())]);
        assert_eq!(plain("<a>\n  <b></b>\n", xml), [(1, 1, "<a> is never closed".to_string())]);
    }

    #[test]
    fn go_mod_follows_new_directives() {
        assert!(plain("module a\n\ngo 1.26\ngodebug default=go1.26\ntool x/y\nrequire (\n\ta v1.0.0 // indirect\n)\nreplace a => ../a\n", go_mod).is_empty());
        assert_eq!(plain("module a\nrequire (\n\tb\n", go_mod).iter().map(|p| p.0).collect::<Vec<_>>(), [3, 2]);
        assert_eq!(plain("modul a\n", go_mod).len(), 1);
    }

    #[test]
    fn the_parser_of_the_language_decides() {
        let bash = crate::pack::Confirm { command: vec!["bash".into(), "-n".into()], pattern: r"line (?P<line>\d+): (?P<message>.*)".into() };
        assert_eq!(ask(&bash, "case $x in\n  (a) echo;;\n  b) echo;;\nesac\n"), Some(vec![]));
        assert_eq!(ask(&bash, "echo\nif true; then\n  echo )\nfi\n").unwrap()[0].0, 3);
    }

    #[test]
    fn comments_are_fine_where_people_write_them() {
        assert!(allows_comments("tsconfig.base.json", None) && allows_comments("x.json", Some(Path::new("/a/.vscode/x.json"))));
        assert!(!allows_comments("package.json", Some(Path::new("/a/package.json"))));
    }
}
