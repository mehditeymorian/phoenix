//! Parsing one file: highlighting for the lines on screen, its structure, and its runnable tests.
use crate::pack::{Loaded, Style};
use std::ops::Range;
use streaming_iterator::StreamingIterator;
use tree_sitter::{InputEdit, Node, Parser, Point, QueryCursor, Tree};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum SymbolKind {
    Function = 0,
    Method = 1,
    Type = 2,
    Interface = 3,
    Struct = 4,
    Enum = 5,
    Constant = 6,
    Variable = 7,
    Field = 8,
    Module = 9,
    Macro = 10,
    Heading = 11,
    Key = 12,
}

impl SymbolKind {
    pub fn from_u8(value: u8) -> Self {
        use SymbolKind::*;
        [Function, Method, Type, Interface, Struct, Enum, Constant, Variable, Field, Module, Macro, Heading, Key]
            .get(value as usize)
            .copied()
            .unwrap_or(Variable)
    }

    fn from_name(name: &str) -> Self {
        use SymbolKind::*;
        match name {
            "function" => Function,
            "method" => Method,
            "interface" | "trait" => Interface,
            "struct" => Struct,
            "class" | "type" => Type,
            "enum" => Enum,
            "constant" => Constant,
            "field" => Field,
            "module" => Module,
            "macro" => Macro,
            "heading" => Heading,
            "key" => Key,
            _ => Variable,
        }
    }

    pub fn label(self) -> &'static str {
        use SymbolKind::*;
        match self {
            Function => "function",
            Method => "method",
            Type => "type",
            Interface => "interface",
            Struct => "struct",
            Enum => "enum",
            Constant => "constant",
            Variable => "variable",
            Field => "field",
            Module => "module",
            Macro => "macro",
            Heading => "heading",
            Key => "key",
        }
    }

    /// What "Go to Class" lists.
    pub fn is_type(self) -> bool {
        use SymbolKind::*;
        matches!(self, Type | Interface | Struct | Enum)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Symbol {
    pub name: String,
    pub kind: SymbolKind,
    /// Receiver or parent, when the grammar says so.
    pub container: String,
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub depth: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Runnable {
    pub kind: String,
    pub name: String,
    pub line: u32,
}

pub fn parse(pack: &Loaded, text: &str, old: Option<&Tree>) -> Option<Tree> {
    let mut parser = Parser::new();
    parser.set_language(&pack.language).ok()?;
    parser.parse(text, old)
}

/// Describes an edit so the next parse only revisits what changed.
pub fn input_edit(start: usize, old_end: usize, new_end: usize, points: [(usize, usize); 3]) -> InputEdit {
    let point = |(row, column): (usize, usize)| Point { row, column };
    InputEdit {
        start_byte: start,
        old_end_byte: old_end,
        new_end_byte: new_end,
        start_position: point(points[0]),
        old_end_position: point(points[1]),
        new_end_position: point(points[2]),
    }
}

/// Styled, non-overlapping spans inside `range`, in order.
pub fn highlight(pack: &Loaded, tree: &Tree, text: &str, range: Range<usize>) -> Vec<(Range<usize>, Style)> {
    let mut cursor = QueryCursor::new();
    cursor.set_byte_range(range.clone());
    let mut found: Vec<(Range<usize>, Style, usize)> = Vec::new();
    let mut captures = cursor.captures(&pack.highlights, tree.root_node(), text.as_bytes());
    while let Some((matched, index)) = captures.next() {
        let capture = matched.captures()[*index];
        let Some(style) = pack.styles[capture.index as usize] else { continue };
        let span = capture.node.byte_range();
        if span.end <= range.start || span.start >= range.end || span.is_empty() {
            continue;
        }
        // Grammars disagree on whether earlier or later patterns win. Generic captures always lose.
        let rank = match style {
            Style::Variable => 0,
            Style::Field => 1 << 16,
            _ => 2 << 16,
        };
        found.push((span, style, rank + matched.pattern_index));
    }
    // Inner nodes win over outer ones; for the same node, the more specific style wins.
    found.sort_by(|a, b| a.0.start.cmp(&b.0.start).then(b.0.end.cmp(&a.0.end)).then(a.2.cmp(&b.2)));
    let mut spans: Vec<(Range<usize>, Style)> = Vec::with_capacity(found.len());
    let mut stack: Vec<(Range<usize>, Style)> = Vec::new();
    let mut position = range.start;
    let emit = |from: usize, to: usize, style: Style, spans: &mut Vec<(Range<usize>, Style)>| {
        let (from, to) = (from.max(range.start), to.min(range.end));
        if from < to {
            match spans.last_mut() {
                Some((last, last_style)) if last.end == from && *last_style == style => last.end = to,
                _ => spans.push((from..to, style)),
            }
        }
    };
    for (span, style, _) in found {
        while let Some((top, top_style)) = stack.last().cloned() {
            if top.end <= span.start {
                emit(position.max(top.start), top.end, top_style, &mut spans);
                position = position.max(top.end);
                stack.pop();
            } else {
                break;
            }
        }
        if let Some((top, top_style)) = stack.last().cloned() {
            if top == span {
                stack.last_mut().unwrap().1 = style;
                continue;
            }
            emit(position.max(top.start), span.start, top_style, &mut spans);
        }
        position = position.max(span.start);
        stack.push((span, style));
    }
    while let Some((top, style)) = stack.pop() {
        emit(position.max(top.start), top.end, style, &mut spans);
        position = position.max(top.end);
    }
    spans
}

/// Declarations in the file, in order, with nesting depth.
pub fn symbols(pack: &Loaded, tree: &Tree, text: &str) -> Vec<Symbol> {
    let Some(query) = &pack.symbols else { return Vec::new() };
    let names = query.capture_names();
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(query, tree.root_node(), text.as_bytes());
    let mut found: Vec<(Range<usize>, Symbol)> = Vec::new();
    while let Some(matched) = matches.next() {
        let (mut name, mut definition, mut container) = (None, None, None);
        for capture in matched.captures() {
            let label = names[capture.index as usize];
            if label == "name" {
                name = Some(capture.node);
            } else if label == "container" {
                container = Some(capture.node);
            } else {
                definition = Some((capture.node, SymbolKind::from_name(label)));
            }
        }
        let (Some(name), Some((node, kind))) = (name, definition) else { continue };
        let label = node_text(name, text).trim().trim_matches('"');
        if label.is_empty() || label == "_" || label.len() > 300 {
            continue;
        }
        let start = name.start_position();
        let symbol = Symbol {
            name: label.lines().next().unwrap_or_default().to_string(),
            kind,
            container: container.map(|c| node_text(c, text).to_string()).unwrap_or_default(),
            line: start.row as u32,
            column: start.column as u32,
            end_line: node.end_position().row as u32,
            depth: 0,
        };
        found.push((node.byte_range(), symbol));
    }
    found.sort_by(|a, b| {
        a.1.line.cmp(&b.1.line).then(a.1.column.cmp(&b.1.column)).then((b.0.len()).cmp(&a.0.len()))
    });
    found.dedup_by(|b, a| a.1.line == b.1.line && a.1.column == b.1.column);
    let mut open: Vec<(usize, String)> = Vec::new();
    let mut result = Vec::with_capacity(found.len());
    for (range, mut symbol) in found {
        while open.last().is_some_and(|(end, _)| *end <= range.start) {
            open.pop();
        }
        symbol.depth = open.len().min(20) as u8;
        if symbol.container.is_empty()
            && let Some((_, parent)) = open.last()
        {
            symbol.container = parent.clone();
        }
        open.push((range.end, symbol.name.clone()));
        result.push(symbol);
    }
    result
}

pub fn runnables(pack: &Loaded, tree: &Tree, text: &str) -> Vec<Runnable> {
    let Some(query) = &pack.runnables else { return Vec::new() };
    let names = query.capture_names();
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(query, tree.root_node(), text.as_bytes());
    let mut found = Vec::new();
    while let Some(matched) = matches.next() {
        for capture in matched.captures() {
            let kind = names[capture.index as usize];
            if kind.starts_with('_') {
                continue;
            }
            found.push(Runnable {
                kind: kind.to_string(),
                name: node_text(capture.node, text).trim_matches(|c| c == '"' || c == '\'' || c == '`').to_string(),
                line: capture.node.start_position().row as u32,
            });
        }
    }
    found.sort_by_key(|r| r.line);
    found.dedup_by_key(|r| r.line);
    found
}

/// The next larger piece of syntax around a selection, for "Extend Selection".
pub fn enclosing(tree: &Tree, selection: Range<usize>) -> Option<Range<usize>> {
    let mut node: Node = tree.root_node().descendant_for_byte_range(selection.start, selection.end)?;
    loop {
        let range = node.byte_range();
        if range.start < selection.start || range.end > selection.end {
            return Some(range);
        }
        node = node.parent()?;
    }
}

/// Multi-line blocks that can be folded, as (first line, last line).
/// Brackets with how deep each pair is, in order. `None` is one without a partner. Those in text and comments are
/// not brackets, and the tree knows the difference.
pub fn brackets(tree: &Tree) -> Vec<(usize, Option<u8>)> {
    let mut out: Vec<(usize, Option<u8>)> = Vec::new();
    let mut open: Vec<(usize, &str)> = Vec::new();
    let mut cursor = tree.walk();
    loop {
        let node = cursor.node();
        if node.child_count() == 0 && !node.is_named() && !node.is_missing() {
            // Some grammars have tokens such as `${` or `#[`, whose last sign is the bracket.
            let kind = node.kind();
            let at = node.end_byte().saturating_sub(1);
            match kind.chars().last() {
                Some('(' | '[' | '{') => {
                    open.push((out.len(), &kind[kind.len() - 1..]));
                    out.push((at, None));
                }
                Some(close @ (')' | ']' | '}')) if kind.len() == 1 => {
                    let partner = match close { ')' => "(", ']' => "[", _ => "{" };
                    match open.iter().rposition(|o| o.1 == partner) {
                        Some(i) => {
                            let depth = Some(i.min(255) as u8);
                            out[open[i].0].1 = depth;
                            open.truncate(i);
                            out.push((at, depth));
                        }
                        None => out.push((at, None)),
                    }
                }
                _ => {}
            }
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return out;
            }
        }
    }
}

pub fn folds(tree: &Tree) -> Vec<(u32, u32)> {
    let mut folds: Vec<(u32, u32)> = Vec::new();
    let mut cursor = tree.walk();
    let mut visited = false;
    loop {
        if !visited {
            let node = cursor.node();
            let (start, end) = (node.start_position().row as u32, node.end_position().row as u32);
            let kind = node.kind();
            if end > start + 1
                && node.is_named()
                && node.parent().is_some()
                && ["block", "body", "literal_value", "list", "object", "array", "comment", "element", "section"]
                    .iter()
                    .any(|k| kind.contains(k))
                && folds.last().is_none_or(|last| last.0 != start)
            {
                folds.push((start, end));
            }
            if end > start + 1 && cursor.goto_first_child() {
                continue;
            }
        }
        if cursor.goto_next_sibling() {
            visited = false;
        } else if cursor.goto_parent() {
            visited = true;
        } else {
            break;
        }
    }
    folds
}

fn node_text<'a>(node: Node, text: &'a str) -> &'a str {
    text.get(node.byte_range()).unwrap_or_default()
}
