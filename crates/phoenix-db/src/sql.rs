//! Just enough SQL reading for a client: where statements start and end, which ones are dangerous, how
//! to quote, and which tables a query names.
use crate::Kind;
use std::ops::Range;

/// Byte ranges of the statements in a script, without the semicolons.
pub fn statements(sql: &str) -> Vec<Range<usize>> {
    let bytes = sql.as_bytes();
    let mut out = Vec::new();
    let (mut start, mut i) = (0, 0);
    let mut finish = |from: usize, to: usize| {
        let text = &sql[from..to];
        let lead = text.len() - text.trim_start().len();
        if !strip_comments(text).trim().is_empty() {
            out.push(from + lead..from + text.trim_end().len());
        }
    };
    while i < bytes.len() {
        i = match bytes[i] {
            b';' => {
                finish(start, i);
                start = i + 1;
                i + 1
            }
            _ => skip(sql, i),
        };
    }
    finish(start, bytes.len());
    out
}

/// The end of the token at `i`: a string, a comment, a dollar-quoted body, or one character.
fn skip(sql: &str, i: usize) -> usize {
    let (bytes, rest) = (sql.as_bytes(), &sql[i..]);
    let until = |needle: &str, from: usize| sql[from..].find(needle).map_or(sql.len(), |p| from + p + needle.len());
    match bytes[i] {
        quote @ (b'\'' | b'"' | b'`') => {
            let mut k = i + 1;
            while k < bytes.len() {
                if bytes[k] == b'\\' && quote == b'\'' && bytes.get(k + 1) == Some(&b'\'') && bytes.get(k + 2).is_some_and(|b| *b != b';' && *b != b')' && *b != b',') {
                    k += 2;
                } else if bytes[k] == quote {
                    if bytes.get(k + 1) == Some(&quote) { k += 2 } else { return k + 1 }
                } else {
                    k += 1;
                }
            }
            sql.len()
        }
        b'-' if rest.starts_with("--") => until("\n", i),
        b'/' if rest.starts_with("/*") => until("*/", i + 2),
        b'$' => match rest[1..].find('$').filter(|n| rest[1..1 + n].chars().all(|c| c.is_alphanumeric() || c == '_') && !rest[1..].starts_with(|c: char| c.is_ascii_digit())) {
            Some(n) => until(&rest[..n + 2], i + n + 2),
            None => i + 1,
        },
        _ => i + rest.chars().next().map_or(1, char::len_utf8),
    }
}

fn strip_comments(sql: &str) -> String {
    let (mut out, mut i) = (String::new(), 0);
    while i < sql.len() {
        let next = skip(sql, i);
        let token = &sql[i..next];
        if !(token.starts_with("--") || token.starts_with("/*")) {
            out.push_str(token);
        } else {
            out.push(' ');
        }
        i = next;
    }
    out
}

/// The statement around a position; just after a semicolon it is still the one before.
pub fn statement_at(sql: &str, at: usize) -> Option<Range<usize>> {
    let all = statements(sql);
    let inside = all.iter().find(|r| r.start <= at && at <= r.end + 1);
    // Between statements, the next one is what the caret is heading for.
    inside.or_else(|| all.iter().find(|r| r.start > at)).or(all.last()).cloned()
}

/// Upper-case words outside strings and comments, for looking at a statement's shape.
fn words(sql: &str) -> Vec<String> {
    let clean = strip_comments(sql);
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    let mut depth = 0i32;
    while i < clean.len() {
        let next = skip(&clean, i);
        let c = clean[i..].chars().next().unwrap();
        if c == '(' { depth += 1 } else if c == ')' { depth -= 1 }
        if c.is_alphabetic() || c == '_' {
            let end = clean[i..].find(|c: char| !(c.is_alphanumeric() || c == '_')).map_or(clean.len(), |n| i + n);
            if depth == 0 {
                out.push(clean[i..end].to_uppercase());
            }
            i = end;
        } else {
            i = next;
        }
    }
    out
}

pub fn first_word(sql: &str) -> String {
    words(sql).into_iter().next().unwrap_or_default()
}

/// Whether the statement gives rows back that can be cut off at a limit.
pub fn is_query(sql: &str) -> bool {
    let words = words(sql);
    match words.first().map(String::as_str) {
        Some("SELECT" | "TABLE" | "VALUES") => !words.iter().any(|w| w == "INTO"),
        Some("WITH") => !words.iter().any(|w| matches!(w.as_str(), "INSERT" | "UPDATE" | "DELETE" | "MERGE")),
        _ => false,
    }
}

/// Why a statement deserves a second look before it runs.
pub fn danger(sql: &str) -> Option<&'static str> {
    let words = words(sql);
    let has = |w: &str| words.iter().any(|x| x == w);
    match words.first().map(String::as_str)? {
        "DELETE" if !has("WHERE") => Some("deletes every row, because it has no WHERE"),
        "UPDATE" if !has("WHERE") => Some("changes every row, because it has no WHERE"),
        "TRUNCATE" => Some("deletes every row"),
        "DROP" => Some("drops something, with everything in it"),
        "ALTER" if has("DROP") => Some("removes part of a table"),
        _ => None,
    }
}

pub fn quote_name(kind: Kind, name: &str) -> String {
    let plain = name.starts_with(|c: char| c.is_ascii_lowercase() || c == '_') && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') && !RESERVED.contains(&name.to_uppercase().as_str());
    match kind {
        _ if plain => name.to_string(),
        Kind::Mysql => format!("`{}`", name.replace('`', "``")),
        _ => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

pub fn quote_value(kind: Kind, value: Option<&str>) -> String {
    match value {
        None => "NULL".into(),
        Some(v) if kind == Kind::Mysql => format!("'{}'", v.replace('\\', "\\\\").replace('\'', "''")),
        Some(v) => format!("'{}'", v.replace('\'', "''")),
    }
}

pub const RESERVED: &[&str] = &[
    "ALL", "AND", "AS", "ASC", "BETWEEN", "BY", "CASE", "CHECK", "COLUMN", "CONSTRAINT", "CREATE", "CROSS", "DEFAULT", "DELETE", "DESC", "DISTINCT", "DROP",
    "ELSE", "END", "EXISTS", "FOREIGN", "FROM", "FULL", "GROUP", "HAVING", "IN", "INDEX", "INNER", "INSERT", "INTO", "IS", "JOIN", "KEY", "LEFT", "LIKE",
    "LIMIT", "NOT", "NULL", "OFFSET", "ON", "OR", "ORDER", "OUTER", "PRIMARY", "REFERENCES", "RETURNING", "RIGHT", "SELECT", "SET", "TABLE", "THEN", "TO",
    "UNION", "UNIQUE", "UPDATE", "USER", "USING", "VALUES", "VIEW", "WHEN", "WHERE", "WITH",
];

/// (table, name it goes by) for the tables a statement reads or writes.
pub fn tables_in(sql: &str) -> Vec<(String, String)> {
    let clean = strip_comments(sql);
    let mut tokens: Vec<String> = Vec::new();
    let mut i = 0;
    while i < clean.len() {
        let c = clean[i..].chars().next().unwrap();
        let end = if c.is_alphanumeric() || c == '_' { clean[i..].find(|c: char| !(c.is_alphanumeric() || c == '_')).map_or(clean.len(), |n| i + n) } else { skip(&clean, i) };
        if !c.is_whitespace() {
            tokens.push(clean[i..end].to_string());
        }
        i = end;
    }
    let is_name = |t: &str| t.starts_with(['"', '`']) || (t.starts_with(|c: char| c.is_alphabetic() || c == '_') && !RESERVED.contains(&t.to_uppercase().as_str()));
    let bare = |t: &str| t.trim_matches(['"', '`']).to_string();
    let mut out = Vec::new();
    let mut k = 0;
    while k < tokens.len() {
        if !matches!(tokens[k].to_uppercase().as_str(), "FROM" | "JOIN" | "UPDATE" | "INTO") {
            k += 1;
            continue;
        }
        k += 1;
        // A FROM may list several tables.
        while k < tokens.len() && is_name(&tokens[k]) {
            let mut name = bare(&tokens[k]);
            k += 1;
            while k + 1 < tokens.len() && tokens[k] == "." && is_name(&tokens[k + 1]) {
                name = bare(&tokens[k + 1]);
                k += 2;
            }
            if k < tokens.len() && tokens[k].eq_ignore_ascii_case("as") {
                k += 1;
            }
            let alias = tokens.get(k).filter(|t| is_name(t)).map(|t| bare(t));
            k += alias.is_some() as usize;
            out.push((name.clone(), alias.unwrap_or(name)));
            if tokens.get(k).is_some_and(|t| t == ",") { k += 1 } else { break }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_scripts() {
        let sql = "select 'a;b'; -- c;d\ncreate function f() returns int as $$ begin; return 1; end $$ language plpgsql;\n/* ; */ ;\nselect \"x;\"";
        let parts: Vec<&str> = statements(sql).into_iter().map(|r| &sql[r]).collect();
        assert_eq!(parts.len(), 3);
        assert!(parts[0] == "select 'a;b'" && parts[1].ends_with("plpgsql") && parts[2] == "select \"x;\"");
        assert_eq!(&sql[statement_at(sql, 3).unwrap()], "select 'a;b'");
        assert_eq!(&sql[statement_at(sql, 13).unwrap()], "select 'a;b'");
        assert_eq!(statement_at("", 0), None);
    }

    #[test]
    fn notices_danger() {
        assert!(danger("delete from t").is_some() && danger("DELETE FROM t WHERE id = 1").is_none());
        assert!(danger("update t set a = (select 1 where true)").is_some(), "a WHERE inside brackets protects nothing");
        assert!(danger("update t set a = 'where'").is_some());
        assert!(danger("drop table t").is_some() && danger("select 1").is_none());
        assert!(is_query("with x as (select 1) select * from x") && !is_query("with x as (select 1) insert into t select * from x"));
        assert!(is_query("-- hi\nselect 1") && !is_query("explain select 1"));
    }

    #[test]
    fn quotes_and_finds_tables() {
        assert_eq!(quote_name(Kind::Postgres, "order"), "\"order\"");
        assert_eq!(quote_name(Kind::Postgres, "users"), "users");
        assert_eq!(quote_name(Kind::Mysql, "My Table"), "`My Table`");
        assert_eq!(quote_value(Kind::Mysql, Some("a'\\")), "'a''\\\\'");
        assert_eq!(quote_value(Kind::Sqlite, None), "NULL");
        let found = tables_in("select * from public.users u join \"Orders\" as o on o.user_id = u.id, items where x");
        assert_eq!(found, [("users".into(), "u".into()), ("Orders".into(), "o".into())]);
        assert_eq!(tables_in("select * from a, b x"), [("a".into(), "a".into()), ("b".into(), "x".into())]);
    }
}
