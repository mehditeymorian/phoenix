//! JSON Tools: format, query and convert, and types from an example.
use super::types::{Language, pascal, types};
use super::{Kind, Node, Wrong};
use crate::kit::{App, Plugin, count, ui};
use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

#[derive(Default)]
pub struct Tools {
    query: String,
    /// The file the window looks into.
    path: Option<String>,
}

/// Where the JSON is: the selection when there is one, else the whole file.
struct Place {
    text: String,
    selected: bool,
    path: Option<String>,
    name: String,
}

fn line_of(text: &str, at: usize) -> usize {
    text[..at.min(text.len())].matches('\n').count() + 1
}

fn explain(text: &str, (at, what): Wrong) -> anyhow::Error {
    anyhow!("line {}: {what}", line_of(text, at))
}

fn place(app: &mut App, context: &Value) -> Result<Place> {
    let selection = context["selection"].as_str().unwrap_or_default();
    let path = context["path"].as_str().map(str::to_string);
    let name = path.as_deref().and_then(|p| p.rsplit('/').next()).and_then(|n| n.split('.').next()).filter(|n| !n.is_empty()).unwrap_or("Root").to_string();
    let selected = !selection.trim().is_empty();
    let text = if selected { selection.to_string() } else { app.text(None)? };
    Ok(Place { text, selected, path, name })
}

fn put(app: &mut App, place: &Place, new: &str) -> Result<()> {
    if place.selected {
        app.call("editor/replace_selection", json!({ "text": new }))?;
        return Ok(());
    }
    app.set_text(None, &place.text, new)
}

/// The indentation a file already uses, or two spaces.
fn indent_of(text: &str) -> String {
    let first = text.lines().skip(1).find(|l| l.starts_with([' ', '\t']) && !l.trim().is_empty());
    first.map_or("  ".into(), |l| l[..l.len() - l.trim_start().len()].chars().take(8).collect())
}

/// Offset of a caret given as line and column in characters, both from 1.
fn offset(text: &str, line: u64, column: u64) -> usize {
    let mut start = 0;
    for l in text.split_inclusive('\n').take(line.saturating_sub(1) as usize) {
        start += l.len();
    }
    let own = text[start..].split('\n').next().unwrap_or_default();
    start + own.char_indices().nth(column.saturating_sub(1) as usize).map_or(own.len(), |c| c.0)
}

impl Plugin for Tools {
    fn command(&mut self, app: &mut App, id: &str, context: &Value) -> Result<()> {
        let place = place(app, context)?;
        let text = &place.text;
        let wrong = |e: Wrong| explain(text, e);
        match id {
            "format" => {
                let new = super::format(text, &indent_of(text)).map_err(wrong)?;
                if new == *text { app.say("It is formatted already") } else { put(app, &place, &new)? }
            }
            "minify" => {
                let new = super::minify(text).map_err(wrong)?;
                put(app, &place, &new)?;
            }
            "sort" => {
                if super::has_comments(text) {
                    bail!("sorting would lose the comments");
                }
                let mut root = super::parse(text).map_err(wrong)?;
                super::sort_keys(&mut root);
                let mut new = super::format(&super::write(&root, text), &indent_of(text)).map_err(|e| anyhow!(e.1))?;
                if text.ends_with('\n') {
                    new.push('\n');
                }
                put(app, &place, &new)?;
            }
            "path" => {
                let full = app.text(None)?;
                let root = super::parse(&full).map_err(|e| explain(&full, e))?;
                let path = super::path_at(&root, offset(&full, context["line"].as_u64().unwrap_or(1), context["column"].as_u64().unwrap_or(1)));
                app.copy(&path)?;
                app.say(format!("Copied {path}"));
            }
            "query" => {
                self.path = place.path.clone();
                app.reveal("query");
                app.show(self, "query")?;
            }
            "types" => {
                let root = super::parse(text).map_err(wrong)?;
                let choices: Vec<_> = Language::ALL.iter().map(|l| (l.1.to_string(), String::new())).collect();
                let Some(i) = app.pick("Types from this JSON", &choices)? else { return Ok(()) };
                let (language, _, extension) = Language::ALL[i];
                app.scratch(extension, &types(&root, &pascal(&place.name), language))?;
            }
            "convert" => {
                let extension = place.path.as_deref().and_then(|p| p.rsplit_once('.')).map(|p| p.1.to_lowercase()).unwrap_or_default();
                let (extension, new) = match extension.as_str() {
                    "yaml" | "yml" => ("json", from_yaml(text)?),
                    "csv" | "tsv" => ("json", from_csv(text, if extension == "tsv" { '\t' } else { ',' })?),
                    _ => {
                        let root = super::parse(text).map_err(wrong)?;
                        let mut choices = vec![("YAML".to_string(), String::new())];
                        if to_csv(&root).is_some() {
                            choices.push(("CSV".into(), "a row for each object".into()));
                        }
                        match app.pick("Convert this JSON to", &choices)? {
                            Some(0) => ("yaml", to_yaml(&root)),
                            Some(_) => ("csv", to_csv(&root).unwrap_or_default()),
                            None => return Ok(()),
                        }
                    }
                };
                app.scratch(extension, &new)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn panel(&mut self, app: &mut App, _: &str) -> Result<Value> {
        let mut out = vec![ui::input("query", "$.items[?(@.price > 10)].name", &self.query)];
        let text = match app.text(self.path.as_deref()) {
            Ok(text) => text,
            Err(_) => {
                out.push(ui::muted("Open a JSON file, then type a path and press Enter."));
                return Ok(ui::column(out));
            }
        };
        if self.query.is_empty() {
            out.push(ui::muted("Type a JSONPath and press Enter. Copy JSON Path gives the one at the caret."));
            return Ok(ui::column(out));
        }
        let root = match super::parse(&text) {
            Ok(root) => root,
            Err(error) => {
                out.push(ui::text(explain(&text, error).to_string()));
                return Ok(ui::column(out));
            }
        };
        match super::query(&root, &self.query) {
            Err(error) => out.push(ui::text(error)),
            Ok(found) => {
                out.push(ui::bar(vec![ui::muted(count(found.len(), "match").replace("matchs", "matches")), ui::button("Open as a file", "all", Value::Null)]));
                for (path, node) in found.iter().take(500) {
                    let short: String = super::write(node, &text).chars().take(160).collect();
                    out.push(ui::row(short, path.clone(), "right", "go", json!(line_of(&text, node.span.start))));
                }
            }
        }
        Ok(ui::column(out))
    }

    fn action(&mut self, app: &mut App, name: &str, value: &Value) -> Result<()> {
        match name {
            "query" => {
                self.query = value.as_str().unwrap_or_default().trim().to_string();
                app.show(self, "query")
            }
            "go" => match self.path.clone() {
                Some(path) => app.open(&path, value.as_u64().map(|l| l as usize)),
                None => Ok(()),
            },
            "all" => {
                let text = app.text(self.path.as_deref())?;
                let root = super::parse(&text).map_err(|e| explain(&text, e))?;
                let found = super::query(&root, &self.query).map_err(|e| anyhow!(e))?;
                let list = format!("[{}]", found.iter().map(|f| super::write(f.1, &text)).collect::<Vec<_>>().join(","));
                app.scratch("json", &super::format(&list, "  ").map_err(|e| anyhow!(e.1))?)
            }
            _ => Ok(()),
        }
    }
}

// ---------------------------------------------------------------- other formats

pub fn to_yaml(node: &Node) -> String {
    fn plain(text: &str) -> String {
        let odd = text.is_empty()
            || text.trim() != text
            || text.starts_with(|c: char| "!&*-?|>@`%#{}[],\"'=:".contains(c) || c.is_ascii_digit() || c == '.' || c == '+')
            || text.contains(": ") || text.contains(" #") || text.ends_with(':')
            || text.chars().any(char::is_control)
            || ["true", "false", "null", "yes", "no", "on", "off", "~", "y", "n"].contains(&text.to_lowercase().as_str());
        if odd { super::quote(text) } else { text.to_string() }
    }
    fn write(node: &Node, depth: usize, out: &mut String) {
        let pad = "  ".repeat(depth);
        match &node.kind {
            Kind::Null => out.push_str("null\n"),
            Kind::Bool(b) => out.push_str(&format!("{b}\n")),
            Kind::Number(n) => out.push_str(&format!("{n}\n")),
            Kind::Text(t) if t.contains('\n') && !t.contains('\r') && !t.starts_with([' ', '\n']) && t.lines().all(|l| l.trim_end() == l) => {
                out.push_str(if t.ends_with("\n\n") { "|+\n" } else if t.ends_with('\n') { "|\n" } else { "|-\n" });
                t.lines().for_each(|l| out.push_str(&if l.is_empty() { "\n".to_string() } else { format!("{pad}{l}\n") }));
            }
            Kind::Text(t) => out.push_str(&format!("{}\n", plain(t))),
            Kind::List(l) if l.is_empty() => out.push_str("[]\n"),
            Kind::Map(m) if m.is_empty() => out.push_str("{}\n"),
            Kind::List(l) => {
                for (i, n) in l.iter().enumerate() {
                    if i > 0 || depth > 0 && !out.ends_with("- ") { out.push_str(&pad) }
                    out.push_str("- ");
                    write(n, depth + 1, out);
                }
            }
            Kind::Map(m) => {
                for (i, (k, _, v)) in m.iter().enumerate() {
                    if i > 0 || !out.ends_with("- ") { out.push_str(&pad) }
                    out.push_str(&plain(k));
                    out.push(':');
                    out.push(if matches!(&v.kind, Kind::List(l) if !l.is_empty()) || matches!(&v.kind, Kind::Map(m) if !m.is_empty()) { '\n' } else { ' ' });
                    write(v, depth + 1, out);
                }
            }
        }
    }
    let mut out = String::new();
    write(node, 0, &mut out);
    out
}

pub fn from_yaml(text: &str) -> Result<String> {
    use yaml_rust2::{Yaml, YamlLoader};
    fn write(y: &Yaml) -> String {
        match y {
            Yaml::Real(r) if r.parse::<f64>().is_ok_and(f64::is_finite) && super::is_number(r) => r.clone(),
            Yaml::Real(r) => super::quote(r),
            Yaml::Integer(i) => i.to_string(),
            Yaml::String(s) => super::quote(s),
            Yaml::Boolean(b) => b.to_string(),
            Yaml::Array(a) => format!("[{}]", a.iter().map(write).collect::<Vec<_>>().join(",")),
            Yaml::Hash(h) => {
                let key = |k: &Yaml| match k { Yaml::String(s) => super::quote(s), other => super::quote(&write(other)) };
                format!("{{{}}}", h.iter().map(|(k, v)| format!("{}:{}", key(k), write(v))).collect::<Vec<_>>().join(","))
            }
            _ => "null".into(),
        }
    }
    let all = YamlLoader::load_from_str(text)?;
    let whole = match &all[..] {
        [one] => write(one),
        many => format!("[{}]", many.iter().map(write).collect::<Vec<_>>().join(",")),
    };
    Ok(super::format(&whole, "  ").map_err(|e| anyhow!(e.1))? + "\n")
}

/// For a list of objects. Columns appear in the order they are first seen.
pub fn to_csv(node: &Node) -> Option<String> {
    let Kind::List(rows) = &node.kind else { return None };
    let mut heads: Vec<&str> = Vec::new();
    for row in rows {
        let Kind::Map(m) = &row.kind else { return None };
        m.iter().for_each(|(k, _, _)| if !heads.contains(&k.as_str()) { heads.push(k) });
    }
    let cell = |t: &str| if t.contains([',', '"', '\n', '\r']) { format!("\"{}\"", t.replace('"', "\"\"")) } else { t.to_string() };
    let mut out = heads.iter().map(|h| cell(h)).collect::<Vec<_>>().join(",") + "\n";
    for row in rows {
        let Kind::Map(m) = &row.kind else { continue };
        let cells = heads.iter().map(|h| m.iter().find(|e| e.0 == *h).map_or(String::new(), |e| match &e.2.kind {
            Kind::Null => String::new(),
            Kind::Text(t) => cell(t),
            _ => cell(&super::write(&e.2, "")),
        }));
        out += &(cells.collect::<Vec<_>>().join(",") + "\n");
    }
    (!heads.is_empty()).then_some(out)
}

pub fn from_csv(text: &str, comma: char) -> Result<String> {
    let (mut rows, mut row, mut cell, mut quoted) = (Vec::new(), Vec::new(), String::new(), false);
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => { chars.next(); cell.push('"') }
            '"' if quoted => quoted = false,
            '"' if cell.is_empty() => quoted = true,
            c if quoted => cell.push(c),
            '\r' => {}
            '\n' => { row.push(std::mem::take(&mut cell)); rows.push(std::mem::take(&mut row)) }
            c if c == comma => row.push(std::mem::take(&mut cell)),
            c => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows.retain(|r: &Vec<String>| r.iter().any(|c| !c.is_empty()));
    let mut rows = rows.into_iter();
    let heads = rows.next().ok_or_else(|| anyhow!("there is nothing in this file"))?;
    // Numbers become numbers, except ones a round trip would change, such as 007.
    let value = |t: &str| if super::is_number(t) || t == "true" || t == "false" { t.to_string() } else { super::quote(t) };
    let objects: Vec<String> = rows.map(|r| format!("{{{}}}", heads.iter().zip(r.iter().map(String::as_str).chain(std::iter::repeat(""))).map(|(h, c)| format!("{}:{}", super::quote(h), if c.is_empty() { "null".into() } else { value(c) })).collect::<Vec<_>>().join(","))).collect();
    Ok(super::format(&format!("[{}]", objects.join(",")), "  ").map_err(|e| anyhow!(e.1))? + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_go_round() {
        let source = r#"{"a":[1,{"b":"yes","c":[]},[2,3]],"t":"two\nlines\n","n":"007","e":"","d":{"x y":1.50}}"#;
        let root = super::super::parse(source).unwrap();
        let yaml = to_yaml(&root);
        assert!(yaml.starts_with("a:\n  - 1\n  - b: \"yes\"\n    c: []\n  - - 2\n    - 3\nt: |\n  two\n  lines\n\"n\": \"007\"\n"), "{yaml}");
        let back = super::super::minify(&from_yaml(&yaml).unwrap()).unwrap();
        assert_eq!(back, source);
        let rows = super::super::parse(r#"[{"a":1,"b":"x,\"y\""},{"a":null,"c":true}]"#).unwrap();
        let csv = to_csv(&rows).unwrap();
        assert_eq!(csv, "a,b,c\n1,\"x,\"\"y\"\"\",\n,,true\n");
        assert_eq!(super::super::minify(&from_csv(&csv, ',').unwrap()).unwrap(), r#"[{"a":1,"b":"x,\"y\"","c":null},{"a":null,"b":null,"c":true}]"#);
        assert!(from_csv("id\n007\n", ',').unwrap().contains("\"007\""));
        assert_eq!(offset("ab\ncé d", 2, 4), 7);
    }
}
