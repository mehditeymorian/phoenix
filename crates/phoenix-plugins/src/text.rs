//! Text Tools: change the case, coding or order of what is selected, at every caret.
use crate::kit::{App, Plugin};
use anyhow::{Result, anyhow, bail};
use base64::Engine as _;
use serde_json::{Value, json};

pub struct Text;

/// `parseHTTPRequest2`, `parse-http-request` and `Parse HTTP request` are the same words.
pub fn words(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let (mut out, mut word) = (Vec::new(), String::new());
    for (i, c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            if !word.is_empty() { out.push(std::mem::take(&mut word)) }
            continue;
        }
        let before = i.checked_sub(1).map(|b| chars[b]);
        let starts = c.is_uppercase() && (before.is_some_and(|b| b.is_lowercase() || b.is_ascii_digit()) || (before.is_some_and(char::is_uppercase) && chars.get(i + 1).is_some_and(|n| n.is_lowercase())));
        if starts && !word.is_empty() {
            out.push(std::mem::take(&mut word));
        }
        word.push(*c);
    }
    if !word.is_empty() { out.push(word) }
    out
}

fn upper_first(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map(|c| c.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase()).unwrap_or_default()
}

pub const CASES: [&str; 9] = ["camelCase", "PascalCase", "snake_case", "SCREAMING_SNAKE_CASE", "kebab-case", "dot.case", "path/case", "Title Case", "Sentence case"];

/// Each line on its own, keeping the space around it.
pub fn case(text: &str, to: &str) -> String {
    let one = |line: &str| {
        let inner = line.trim();
        let words = words(inner);
        let low = |glue: &str| words.iter().map(|w| w.to_lowercase()).collect::<Vec<_>>().join(glue);
        let new = match to {
            "camelCase" => words.iter().enumerate().map(|(i, w)| if i == 0 { w.to_lowercase() } else { upper_first(w) }).collect(),
            "PascalCase" => words.iter().map(|w| upper_first(w)).collect(),
            "snake_case" => low("_"),
            "SCREAMING_SNAKE_CASE" => low("_").to_uppercase(),
            "kebab-case" => low("-"),
            "dot.case" => low("."),
            "path/case" => low("/"),
            "Title Case" => words.iter().map(|w| upper_first(w)).collect::<Vec<_>>().join(" "),
            _ => { let all = low(" "); all.chars().next().map(|c| c.to_uppercase().collect::<String>() + &all[c.len_utf8()..]).unwrap_or_default() }
        };
        let start = line.len() - line.trim_start().len();
        format!("{}{new}{}", &line[..start], &line[start + inner.len()..])
    };
    text.split('\n').map(one).collect::<Vec<_>>().join("\n")
}

/// camel, snake, kebab, SCREAMING, Pascal, and round again.
pub fn next_case(text: &str) -> String {
    let round = ["camelCase", "snake_case", "kebab-case", "SCREAMING_SNAKE_CASE", "PascalCase"];
    let now = round.iter().position(|c| case(text, c) == text);
    // One word looks the same in several, so go on until something changes.
    (1..=round.len()).map(|i| case(text, round[(now.unwrap_or(round.len() - 1) + i) % round.len()])).find(|t| t != text).unwrap_or_else(|| text.to_string())
}

fn percent(text: &str) -> String {
    text.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn unpercent(text: &str) -> Result<String> {
    let bytes = text.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = bytes.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
                out.push(hex.ok_or_else(|| anyhow!("% is not followed by two hex digits"))?);
                i += 2;
            }
            b'+' => out.push(b' '),
            b => out.push(b),
        }
        i += 1;
    }
    Ok(String::from_utf8(out)?)
}

fn unbase64(text: &str) -> Result<String> {
    let clean: String = text.chars().filter(|c| !c.is_whitespace() && *c != '=').map(|c| match c { '-' => '+', '_' => '/', c => c }).collect();
    let bytes = base64::engine::general_purpose::STANDARD_NO_PAD.decode(clean).map_err(|_| anyhow!("this is not Base64"))?;
    String::from_utf8(bytes).map_err(|_| anyhow!("this Base64 holds binary data, not text"))
}

fn token(text: &str) -> Result<String> {
    let parts: Vec<&str> = text.trim().trim_start_matches("Bearer ").split('.').collect();
    let [head, body, _] = parts[..] else { bail!("a JWT has three parts with dots between them") };
    let lay = |t: &str| -> Result<String> { crate::json::format(&unbase64(t)?, "  ").map_err(|e| anyhow!(e.1)) };
    Ok(format!("{}\n{}", lay(head)?, lay(body)?))
}

/// Numbers inside text compare as numbers: file2 comes before file10.
fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let split = |t: &str| {
        let mut out: Vec<(String, Option<u128>)> = Vec::new();
        for c in t.chars() {
            let digit = c.is_ascii_digit();
            match out.last_mut() {
                Some(last) if last.0.ends_with(|l: char| l.is_ascii_digit()) == digit => last.0.push(c),
                _ => out.push((c.to_string(), None)),
            }
        }
        out.iter_mut().for_each(|p| p.1 = p.0.parse().ok());
        out
    };
    let (x, y) = (split(a), split(b));
    let each = x.iter().zip(&y).map(|(p, q)| match (p.1, q.1) { (Some(m), Some(n)) => m.cmp(&n), _ => p.0.to_lowercase().cmp(&q.0.to_lowercase()) }).find(|o| o.is_ne());
    each.unwrap_or(x.len().cmp(&y.len())).then_with(|| a.cmp(b))
}

fn lines(text: &str, change: impl FnOnce(Vec<&str>) -> Vec<String>) -> String {
    let (body, end) = match text.strip_suffix('\n') { Some(b) => (b, "\n"), None => (text, "") };
    change(body.split('\n').collect()).join("\n") + end
}

/// Puts the first `mark` of every line in one column.
fn align(text: &str, mark: &str) -> String {
    lines(text, |all| {
        let wide = all.iter().filter_map(|l| l.find(mark)).zip(all.iter().filter(|l| l.contains(mark))).map(|(i, l)| l[..i].trim_end().chars().count()).max().unwrap_or(0);
        all.iter().map(|l| match l.find(mark) {
            Some(i) => { let left = l[..i].trim_end(); format!("{left}{}{}{}", " ".repeat(wide - left.chars().count()), if mark == ":" || mark == "," { "" } else { " " }, &l[i..]) }
            None => l.to_string(),
        }).collect()
    })
}

type Change = (&'static str, &'static str, fn(&str) -> Result<String>);

const CHANGES: &[Change] = &[
    ("Encode for a URL", "%20", |t| Ok(percent(t))),
    ("Decode from a URL", "", unpercent),
    ("Encode as Base64", "", |t| Ok(base64::engine::general_purpose::STANDARD.encode(t))),
    ("Decode from Base64", "also the URL form", unbase64),
    ("Read a JWT", "its two readable parts; the signature is not checked", token),
    ("Escape for JSON", "\\n \\\"", |t| { let q = crate::json::quote(t); Ok(q[1..q.len() - 1].to_string()) }),
    ("Unescape from JSON", "", |t| crate::json::unescape(t).ok_or_else(|| anyhow!("this has a broken escape"))),
    ("Escape for HTML", "&amp;", |t| Ok(t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;"))),
    ("Unescape from HTML", "", |t| Ok(t.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&nbsp;", "\u{a0}").replace("&amp;", "&"))),
    ("Escape for a regular expression", "", |t| Ok(regex::escape(t))),
    ("SHA-256", "", |t| { use sha2::Digest; Ok(sha2::Sha256::digest(t).iter().map(|b| format!("{b:02x}")).collect()) }),
    ("MD5", "not for passwords", |t| { use md5::Digest; Ok(md5::Md5::digest(t).iter().map(|b| format!("{b:02x}")).collect()) }),
    ("Time from a Unix number, or back", "1798000000", time),
    ("Sort lines, numbers in order", "file2 before file10", |t| Ok(lines(t, |mut l| { l.sort_by(|a, b| natural(a, b)); l.into_iter().map(Into::into).collect() }))),
    ("Sort lines by length", "", |t| Ok(lines(t, |mut l| { l.sort_by_key(|l| l.chars().count()); l.into_iter().map(Into::into).collect() }))),
    ("Reverse lines", "", |t| Ok(lines(t, |l| l.into_iter().rev().map(Into::into).collect()))),
    ("Remove repeated lines", "keeps the first", |t| Ok(lines(t, |l| { let mut seen = std::collections::HashSet::new(); l.into_iter().filter(|l| seen.insert(*l)).map(Into::into).collect() }))),
    ("Remove empty lines", "", |t| Ok(lines(t, |l| l.into_iter().filter(|l| !l.trim().is_empty()).map(Into::into).collect()))),
    ("Trim the ends of lines", "", |t| Ok(lines(t, |l| l.into_iter().map(|l| l.trim_end().to_string()).collect()))),
    ("Number the lines", "1. 2. 3.", |t| Ok(lines(t, |l| l.into_iter().enumerate().map(|(i, l)| format!("{}. {l}", i + 1)).collect()))),
    ("Line up at =", "", |t| Ok(align(t, "="))),
    ("Line up at :", "", |t| Ok(align(t, ":"))),
    ("Lines to a quoted list", "'a', 'b'", |t| Ok(t.lines().map(str::trim).filter(|l| !l.is_empty()).map(|l| format!("'{}'", l.replace('\'', "\\'"))).collect::<Vec<_>>().join(", "))),
    ("List to lines", "splits at commas", |t| Ok(t.split(',').map(|p| p.trim().trim_matches(['\'', '"'])).collect::<Vec<_>>().join("\n"))),
];

fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (month <= 2) as i64, month, doy - (153 * mp + 2) / 5 + 1)
}

pub fn iso(seconds: i64) -> String {
    let (y, m, d) = civil(seconds.div_euclid(86_400));
    let s = seconds.rem_euclid(86_400);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", s / 3600, s % 3600 / 60, s % 60)
}

fn time(text: &str) -> Result<String> {
    let text = text.trim();
    if let Ok(n) = text.parse::<i64>() {
        return Ok(iso(if n.abs() > 100_000_000_000 { n / 1000 } else { n }));
    }
    let numbers: Vec<i64> = text.split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty()).map_while(|p| p.parse().ok()).collect();
    let (Some([y, m, d]), rest) = (numbers.first_chunk::<3>().copied(), numbers.get(3..).unwrap_or_default()) else { bail!("write a Unix number, or a date such as 2026-12-28T10:00:00Z") };
    if text.len() > 19 && !text.ends_with('Z') {
        bail!("only times in UTC, ending in Z, can be turned into a number");
    }
    let days = (y - 1970) * 366 + 400;
    // Dates are found by walking back from a day that is surely later.
    let day = (0..days + 400).rev().find(|n| civil(*n) == (y, m, d)).ok_or_else(|| anyhow!("there is no such day after 1970"))?;
    let at = |i: usize| rest.get(i).copied().unwrap_or(0);
    Ok((day * 86_400 + at(0) * 3600 + at(1) * 60 + at(2)).to_string())
}

fn random<const N: usize>() -> Result<[u8; N]> {
    use std::io::Read;
    let mut bytes = [0; N];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// Version 4, or 7 when a time in milliseconds is given.
pub fn uuid(time: Option<u64>) -> Result<String> {
    let mut b: [u8; 16] = random()?;
    if let Some(time) = time {
        b[..6].copy_from_slice(&time.to_be_bytes()[2..]);
    }
    b[6] = b[6] & 0x0f | if time.is_some() { 0x70 } else { 0x40 };
    b[8] = b[8] & 0x3f | 0x80;
    let hex: String = b.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]))
}

pub fn now() -> std::time::Duration {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default()
}

/// `1,2` goes on 3, 4; `a` goes on b; `item-01` goes on item-02.
fn series(first: &str, step: i64, count: usize) -> Option<Vec<String>> {
    if let [c] = first.as_bytes() && c.is_ascii_alphabetic() {
        let start = if c.is_ascii_lowercase() { b'a' } else { b'A' };
        return Some((0..count as i64).map(|i| ((start as i64 + (*c as i64 - start as i64 + i * step).rem_euclid(26)) as u8 as char).to_string()).collect());
    }
    let digits = first.len() - first.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let (head, number) = first.split_at(first.len() - digits);
    let start: i64 = number.parse().ok()?;
    let (head, sign) = match head.strip_suffix('-') { Some("") => ("", -1), _ => (head, 1) };
    let wide = if number.starts_with('0') { number.len() } else { 0 };
    Some((0..count as i64).map(|i| format!("{head}{:0wide$}", start * sign + i * step)).collect())
}

fn selections(context: &Value, key: &str) -> Vec<String> {
    context[key].as_array().into_iter().flatten().map(|s| s.as_str().unwrap_or_default().to_string()).collect()
}

fn put(app: &mut App, texts: Vec<String>, words: bool) -> Result<()> {
    app.call("editor/replace_selections", json!({ "texts": texts, "words": words })).map(|_| ())
}

fn need(selected: &[String]) -> Result<()> {
    if selected.iter().all(|s| s.is_empty()) { bail!("select some text first") }
    Ok(())
}

impl Plugin for Text {
    fn command(&mut self, app: &mut App, id: &str, context: &Value) -> Result<()> {
        // Without a selection, changing the case means the word at each caret.
        let words = matches!(id, "cycle" | "case");
        let selected = selections(context, if words { "words" } else { "selections" });
        match id {
            "cycle" | "case" => {
                need(&selected)?;
                if id == "cycle" {
                    return put(app, selected.iter().map(|s| next_case(s)).collect(), true);
                }
                let shown: Vec<_> = CASES.iter().map(|c| (case(&selected[0].lines().next().unwrap_or_default().chars().take(60).collect::<String>(), c), c.to_string())).collect();
                match app.pick("Change case", &shown)? {
                    Some(i) => put(app, selected.iter().map(|s| case(s, CASES[i])).collect(), true),
                    None => Ok(()),
                }
            }
            "change" => {
                need(&selected)?;
                let shown: Vec<_> = CHANGES.iter().map(|c| (c.0.to_string(), c.1.to_string())).collect();
                let Some(i) = app.pick("Change text", &shown)? else { return Ok(()) };
                let new = selected.iter().map(|s| CHANGES[i].2(s)).collect::<Result<Vec<_>>>()?;
                put(app, new, false)
            }
            "series" => {
                let Some(typed) = app.input("Start, then the step: 1,1 or a or item-01,5", "1,1")? else { return Ok(()) };
                let (first, step) = typed.rsplit_once(',').unwrap_or((&typed, "1"));
                let step = step.trim().parse().map_err(|_| anyhow!("the step must be a whole number"))?;
                // One caret over several lines numbers those lines; several carets get one number each.
                let new = match &selected[..] {
                    [one] if one.contains('\n') => {
                        let numbers = series(first.trim(), step, one.lines().count()).ok_or_else(|| anyhow!("the start must end in a number or be one letter"))?;
                        let mut numbers = numbers.into_iter();
                        vec![lines(one, |l| l.into_iter().map(|l| format!("{} {l}", numbers.next().unwrap_or_default())).collect())]
                    }
                    _ => series(first.trim(), step, selected.len()).ok_or_else(|| anyhow!("the start must end in a number or be one letter"))?,
                };
                put(app, new, false)
            }
            "insert" => {
                let ms = now().as_millis() as u64;
                let mut made: Vec<(&str, Vec<String>)> = Vec::new();
                let each = |make: &dyn Fn() -> Result<String>| (0..selected.len().max(1)).map(|_| make()).collect::<Result<Vec<_>>>();
                made.push(("UUID", each(&|| uuid(None))?));
                made.push(("UUID that sorts by time (v7)", each(&|| uuid(Some(ms)))?));
                made.push(("Password, 24 characters", each(&|| Ok(random::<24>()?.iter().map(|b| b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789-_+=@#%!"[*b as usize % 64] as char).collect()))?));
                made.push(("Secret, 32 bytes in hex", each(&|| Ok(random::<32>()?.iter().map(|b| format!("{b:02x}")).collect()))?));
                made.push(("Time now, UTC", each(&|| Ok(iso((ms / 1000) as i64)))?));
                made.push(("Today", each(&|| Ok(iso((ms / 1000) as i64)[..10].to_string()))?));
                made.push(("Unix seconds", each(&|| Ok((ms / 1000).to_string()))?));
                made.push(("Unix milliseconds", each(&|| Ok(ms.to_string()))?));
                let shown: Vec<_> = made.iter().map(|m| (m.0.to_string(), m.1[0].clone())).collect();
                match app.pick("Insert", &shown)? {
                    Some(i) => app.call("editor/insert", json!({ "texts": made.swap_remove(i).1 })).map(|_| ()),
                    None => Ok(()),
                }
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(name: &str, text: &str) -> String {
        CHANGES.iter().find(|c| c.0 == name).unwrap().2(text).unwrap()
    }

    #[test]
    fn cases() {
        assert_eq!(words("parseHTTPRequest2 for-userId"), ["parse", "HTTP", "Request2", "for", "user", "Id"]);
        for (to, want) in [("camelCase", "parseHttpRequest"), ("snake_case", "parse_http_request"), ("SCREAMING_SNAKE_CASE", "PARSE_HTTP_REQUEST"), ("kebab-case", "parse-http-request"), ("Sentence case", "Parse http request")] {
            for from in ["parseHTTPRequest", "parse-http-request", "Parse HTTP Request", "PARSE_HTTP_REQUEST"] {
                assert_eq!(case(from, to), want);
            }
        }
        assert_eq!(case("  fooBar \nbaz_qux", "kebab-case"), "  foo-bar \nbaz-qux");
        let mut text = "userName".to_string();
        let round: Vec<String> = (0..5).map(|_| { text = next_case(&text); text.clone() }).collect();
        assert_eq!(round, ["user_name", "user-name", "USER_NAME", "UserName", "userName"]);
        assert_eq!(next_case("name"), "NAME");
    }

    #[test]
    fn codings_go_round() {
        let text = "é & <b>\"1+1\"</b>\n";
        for (there, back) in [("Encode for a URL", "Decode from a URL"), ("Encode as Base64", "Decode from Base64"), ("Escape for JSON", "Unescape from JSON"), ("Escape for HTML", "Unescape from HTML")] {
            assert_eq!(change(back, &change(there, text)), text, "{there}");
        }
        assert_eq!(change("SHA-256", "abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(change("MD5", "abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert!(change("Read a JWT", "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.x").contains("\"sub\": \"1\""));
        assert_eq!(change("Time from a Unix number, or back", "1798461540"), "2026-12-28T12:39:00Z");
        assert_eq!(change("Time from a Unix number, or back", "2026-12-28T12:39:00Z"), "1798461540");
        assert_eq!(iso(951_782_400), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn line_changes() {
        assert_eq!(change("Sort lines, numbers in order", "f10\nf2\nF1\n"), "F1\nf2\nf10\n");
        assert_eq!(change("Line up at =", "a = 1\nlong=2\nno"), "a    = 1\nlong =2\nno");
        assert_eq!(change("Lines to a quoted list", "a\n b\n"), "'a', 'b'");
        assert_eq!(change("Remove repeated lines", "a\nb\na"), "a\nb");
        assert_eq!(series("item-08", 1, 3).unwrap(), ["item-08", "item-09", "item-10"]);
        assert_eq!(series("y", 1, 3).unwrap(), ["y", "z", "a"]);
        assert_eq!(series("-1", 1, 3).unwrap(), ["-1", "0", "1"]);
        assert_eq!(uuid(None).unwrap().as_bytes()[14], b'4');
        assert!(uuid(Some(1)).unwrap().starts_with("00000000-0001-7"));
    }
}
