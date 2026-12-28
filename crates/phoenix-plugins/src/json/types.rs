//! Types from an example, for four languages.
use super::{Kind, Node};

#[derive(Debug, Clone, PartialEq)]
enum Shape {
    /// Nothing is known: null, or the inside of an empty list.
    Unknown,
    Bool,
    Whole,
    Real,
    Text,
    List(Box<Shape>),
    /// (key, shape, sometimes missing or null)
    Map(Vec<(String, Shape, bool)>),
    Mixed,
}

fn shape(node: &Node) -> Shape {
    match &node.kind {
        Kind::Null => Shape::Unknown,
        Kind::Bool(_) => Shape::Bool,
        Kind::Number(n) => if n.contains(['.', 'e', 'E']) { Shape::Real } else { Shape::Whole },
        Kind::Text(_) => Shape::Text,
        Kind::List(l) => Shape::List(Box::new(l.iter().map(shape).reduce(join).unwrap_or(Shape::Unknown))),
        Kind::Map(m) => Shape::Map(m.iter().map(|(k, _, v)| (k.clone(), shape(v), matches!(v.kind, Kind::Null))).collect()),
    }
}

/// One shape that fits both.
fn join(a: Shape, b: Shape) -> Shape {
    match (a, b) {
        (a, b) if a == b => a,
        (Shape::Unknown, s) | (s, Shape::Unknown) => s,
        (Shape::Whole, Shape::Real) | (Shape::Real, Shape::Whole) => Shape::Real,
        (Shape::List(a), Shape::List(b)) => Shape::List(Box::new(join(*a, *b))),
        (Shape::Map(mut a), Shape::Map(b)) => {
            for entry in &mut a {
                entry.2 |= !b.iter().any(|e| e.0 == entry.0);
            }
            for (key, shape, some) in b {
                match a.iter_mut().find(|e| e.0 == key) {
                    Some(own) => {
                        own.1 = join(std::mem::replace(&mut own.1, Shape::Unknown), shape);
                        own.2 |= some;
                    }
                    None => a.push((key, shape, true)),
                }
            }
            Shape::Map(a)
        }
        _ => Shape::Mixed,
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Language {
    Go,
    TypeScript,
    Rust,
    Python,
}

impl Language {
    pub const ALL: [(Language, &str, &str); 4] = [(Self::Go, "Go structs", "go"), (Self::TypeScript, "TypeScript types", "ts"), (Self::Rust, "Rust structs", "rs"), (Self::Python, "Python dataclasses", "py")];
}

struct Writer {
    language: Language,
    /// Finished types, the outermost first: (name, text).
    out: Vec<(String, String)>,
}

pub fn types(root: &Node, name: &str, language: Language) -> String {
    let mut writer = Writer { language, out: Vec::new() };
    let top = shape(root);
    let own = writer.name(&top, name);
    let list = matches!(top, Shape::List(_) | Shape::Text | Shape::Whole | Shape::Real | Shape::Bool | Shape::Mixed | Shape::Unknown);
    let mut parts: Vec<String> = Vec::new();
    match language {
        Language::Rust => parts.push("use serde::{Deserialize, Serialize};".into()),
        Language::Python => parts.push("from __future__ import annotations\n\nfrom dataclasses import dataclass\nfrom typing import Any".into()),
        _ => {}
    }
    if list && writer.out.iter().all(|t| t.0 != name) {
        parts.push(match language {
            Language::Go => format!("type {name} {own}"),
            Language::TypeScript => format!("export type {name} = {own};"),
            Language::Rust => format!("pub type {name} = {own};"),
            Language::Python => String::new(),
        });
    }
    // Python reads from top to bottom, so what is used comes first.
    if language == Language::Python {
        writer.out.reverse();
    }
    parts.extend(writer.out.into_iter().map(|t| t.1));
    if list && language == Language::Python {
        parts.push(format!("{name} = {own}"));
    }
    parts.retain(|p| !p.is_empty());
    parts.join(if language == Language::Python { "\n\n\n" } else { "\n\n" }) + "\n"
}

fn words(text: &str) -> Vec<String> {
    crate::text::words(text)
}

pub fn pascal(text: &str) -> String {
    let name: String = words(text).iter().map(|w| { let mut c = w.chars(); c.next().map(|f| f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase()).unwrap_or_default() }).collect();
    if name.starts_with(|c: char| c.is_ascii_digit()) || name.is_empty() { format!("Field{name}") } else { name }
}

fn snake(text: &str) -> String {
    let name = words(text).iter().map(|w| w.to_lowercase()).collect::<Vec<_>>().join("_");
    if name.starts_with(|c: char| c.is_ascii_digit()) || name.is_empty() { format!("field_{name}") } else { name }
}

/// Go writes these in capitals.
fn go_name(text: &str) -> String {
    let name: String = words(text).iter().map(|w| if ["id", "url", "api", "http", "json", "ip", "uuid", "html", "sql", "uri"].contains(&w.to_lowercase().as_str()) { w.to_uppercase() } else { pascal(w) }).collect();
    if name.starts_with(|c: char| c.is_ascii_digit()) || name.is_empty() { format!("Field{name}") } else { name }
}

/// `items` holds an `Item`.
fn one_of(name: &str) -> String {
    let short = name.strip_suffix("ies").map(|n| format!("{n}y")).or_else(|| name.strip_suffix('s').filter(|n| n.len() > 2 && !n.ends_with('s')).map(str::to_string));
    short.unwrap_or_else(|| format!("{name}Item"))
}

impl Writer {
    fn name(&mut self, shape: &Shape, wish: &str) -> String {
        use Language::*;
        let l = self.language;
        match shape {
            Shape::Unknown | Shape::Mixed => match l { Go => "any".into(), TypeScript => "unknown".into(), Rust => "serde_json::Value".into(), Python => "Any".into() },
            Shape::Bool => match l { TypeScript => "boolean".into(), _ => "bool".into() },
            Shape::Whole => match l { Go => "int64".into(), TypeScript => "number".into(), Rust => "i64".into(), Python => "int".into() },
            Shape::Real => match l { Go => "float64".into(), TypeScript => "number".into(), Rust => "f64".into(), Python => "float".into() },
            Shape::Text => match l { Go | TypeScript => "string".into(), Rust => "String".into(), Python => "str".into() },
            Shape::List(inner) => {
                let inner = self.name(inner, &one_of(wish));
                match l { Go => format!("[]{inner}"), TypeScript => format!("{inner}[]"), Rust => format!("Vec<{inner}>"), Python => format!("list[{inner}]") }
            }
            Shape::Map(fields) if fields.is_empty() => match l { Go => "map[string]any".into(), TypeScript => "Record<string, unknown>".into(), Rust => "std::collections::BTreeMap<String, serde_json::Value>".into(), Python => "dict[str, Any]".into() },
            Shape::Map(fields) => {
                let mut name = wish.to_string();
                while self.out.iter().any(|t| t.0 == name) {
                    name.push('2');
                }
                let at = self.out.len();
                self.out.push((name.clone(), String::new()));
                self.out[at].1 = self.map(&name, fields);
                name
            }
        }
    }

    fn map(&mut self, name: &str, fields: &[(String, Shape, bool)]) -> String {
        let mut rows: Vec<[String; 3]> = Vec::new();
        let mut used = std::collections::HashSet::new();
        for (key, shape, some) in fields {
            let kind = self.name(shape, &pascal(key));
            let mut own = match self.language { Language::Go => go_name(key), Language::TypeScript => key.clone(), _ => snake(key) };
            while !used.insert(own.clone()) {
                own.push('2');
            }
            let quoted = super::quote(key);
            rows.push(match self.language {
                Language::Go => {
                    let pointer = *some && !kind.starts_with(['[', 'm']) && kind != "any";
                    [own, format!("{}{kind}", if pointer { "*" } else { "" }), format!("`json:\"{key}{}\"`", if *some { ",omitempty" } else { "" })]
                }
                Language::TypeScript => {
                    let plain = own.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$') && !own.starts_with(|c: char| c.is_ascii_digit());
                    [format!("{}{}", if plain { own } else { quoted }, if *some { "?" } else { "" }), if *some && kind != "unknown" { format!("{kind} | null") } else { kind }, String::new()]
                }
                Language::Rust => {
                    let reserved = ["type", "match", "ref", "move", "use", "fn", "struct", "enum", "impl", "in", "loop", "mod", "self", "where", "async", "box", "final", "override", "as", "static", "const", "let", "if", "else", "for", "while", "return", "trait", "pub", "mut", "crate", "super", "true", "false", "dyn", "abstract", "become", "do", "macro", "priv", "typeof", "unsized", "virtual", "yield", "try", "extern", "unsafe", "break", "continue"].contains(&own.as_str());
                    let own = if reserved { format!("{own}_") } else { own };
                    let rename = if own == *key { String::new() } else { format!("    #[serde(rename = {quoted})]\n") };
                    [own, if *some && !kind.ends_with("Value") { format!("Option<{kind}>") } else { kind }, rename]
                }
                Language::Python => {
                    let reserved = ["class", "from", "import", "def", "return", "is", "in", "not", "and", "or", "pass", "global", "lambda", "with", "as", "if", "else", "for", "while", "try", "yield", "del", "async", "await", "none", "true", "false", "raise", "assert", "except", "finally", "nonlocal", "break", "continue", "elif"].contains(&own.as_str());
                    let own = if reserved { format!("{own}_") } else { own };
                    let remark = if own == *key { String::new() } else { format!("  # {key}") };
                    [own, if *some && kind != "Any" { format!("{kind} | None") } else { kind }, remark]
                }
            });
        }
        // Dataclass fields with a default have to come last.
        if self.language == Language::Python {
            rows.sort_by_key(|r| r[1].ends_with("| None"));
        }
        let wide = |i: usize| rows.iter().map(|r| r[i].chars().count()).max().unwrap_or(0);
        let (first, second) = (wide(0), wide(1));
        let body: Vec<String> = rows
            .iter()
            .map(|r| match self.language {
                Language::Go => format!("\t{:first$} {:second$} {}", r[0], r[1], r[2]),
                Language::TypeScript => format!("  {}: {};", r[0], r[1]),
                Language::Rust => format!("{}    pub {}: {},", r[2], r[0], r[1]),
                Language::Python => format!("    {}: {}{}{}", r[0], r[1], if r[1].ends_with("| None") { " = None" } else { "" }, r[2]),
            })
            .collect();
        let body = body.join("\n");
        match self.language {
            Language::Go => format!("type {name} struct {{\n{body}\n}}"),
            Language::TypeScript => format!("export interface {name} {{\n{body}\n}}"),
            Language::Rust => format!("#[derive(Debug, Clone, Serialize, Deserialize)]\npub struct {name} {{\n{body}\n}}"),
            Language::Python => format!("@dataclass\nclass {name}:\n{body}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{"id":1,"userName":"a","type":"x","tags":["a"],"items":[{"price":1,"note":null},{"price":2.5,"sku":"s"}],"owner":{"id":7},"none":[]}"#;

    #[test]
    fn writes_types_people_would() {
        let root = super::super::parse(SAMPLE).unwrap();
        let go = types(&root, "Order", Language::Go);
        assert!(go.starts_with("type Order struct {\n\tID       int64    `json:\"id\"`\n\tUserName string   `json:\"userName\"`"), "{go}");
        assert!(go.contains("type Item struct {\n\tPrice float64 `json:\"price\"`\n\tNote  any     `json:\"note,omitempty\"`\n\tSku   *string `json:\"sku,omitempty\"`\n}"), "{go}");
        let ts = types(&root, "Order", Language::TypeScript);
        assert!(ts.contains("items: Item[];") && ts.contains("sku?: string | null;") && ts.contains("none: unknown[];"), "{ts}");
        let rust = types(&root, "Order", Language::Rust);
        assert!(rust.contains("    #[serde(rename = \"type\")]\n    pub type_: String,") && rust.contains("pub sku: Option<String>,"), "{rust}");
        let python = types(&root, "Order", Language::Python);
        assert!(python.find("class Item").unwrap() < python.find("class Order").unwrap() && python.contains("user_name: str  # userName"), "{python}");
        assert!(types(&super::super::parse("[{\"a\":1}]").unwrap(), "Rows", Language::TypeScript).starts_with("export type Rows = Row[];"));
    }
}
