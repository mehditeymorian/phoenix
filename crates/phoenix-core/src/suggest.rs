//! What could come next, from the text alone: no server, no model, no waiting.
//!
//! Words come from the file, best the ones nearby. Keywords come from the grammar. The rest of a line is guessed from
//! how the same beginning went on elsewhere in the project: code repeats itself, and what it repeats is what people
//! grow tired of typing.
use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Every keyword of a language, as its grammar spells them.
pub fn keywords(language: &tree_sitter::Language) -> Vec<String> {
    let mut out: Vec<String> = (0..language.node_kind_count() as u16)
        .filter(|id| !language.node_kind_is_named(*id))
        .filter_map(|id| language.node_kind_for_id(id))
        .filter(|k| k.len() > 1 && k.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') && !k.starts_with('_'))
        .map(str::to_string)
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Words of a text, those closest to `at` first. The word being typed is not one of them.
pub fn words(text: &str, at: usize, typed: &str, limit: usize) -> Vec<String> {
    let mut best: HashMap<&str, usize> = HashMap::new();
    let mut start = None;
    for (i, c) in text.char_indices().chain([(text.len(), ' ')]) {
        match (start, is_word(c)) {
            (None, true) => start = Some(i),
            (Some(from), false) => {
                let word = &text[from..i];
                if word.len() > 2 && !word.starts_with(|c: char| c.is_ascii_digit()) && !(from <= at && at <= i) && word != typed {
                    let distance = if i <= at { at - i } else { (from - at) * 2 };
                    best.entry(word).and_modify(|d| *d = (*d).min(distance)).or_insert(distance);
                }
                start = None;
            }
            _ => {}
        }
    }
    let mut out: Vec<(&str, usize)> = best.into_iter().collect();
    out.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(b.0)));
    out.into_iter().take(limit).map(|w| w.0.to_string()).collect()
}

/// Names seen after a dot. Those after the same receiver come first; others only when it was never seen.
pub fn members(text: &str, receiver: &str, at: usize) -> Vec<String> {
    let (mut same, mut others): (Vec<(usize, &str)>, Vec<(usize, &str)>) = Default::default();
    for (dot, sign) in text.match_indices(['.', ':']) {
        if dot + 1 == at || (sign == ":" && !text[..dot].ends_with(':')) {
            continue;
        }
        let rest = &text[dot + 1..];
        let len = rest.find(|c| !is_word(c)).unwrap_or(rest.len());
        let name = &rest[..len];
        if len < 2 || name.starts_with(|c: char| c.is_ascii_digit()) || (dot + 1..=dot + 1 + len).contains(&at) {
            continue;
        }
        let before = text[..dot].trim_end_matches([':', '?', '!']);
        let from = before.char_indices().rev().take_while(|c| is_word(c.1)).last().map_or(before.len(), |c| c.0);
        let distance = dot.abs_diff(at);
        if !receiver.is_empty() && &before[from..] == receiver { same.push((distance, name)) } else if from < before.len() { others.push((distance, name)) }
    }
    let mut chosen = if same.is_empty() { others } else { same };
    chosen.sort_unstable();
    let mut seen = std::collections::HashSet::new();
    chosen.into_iter().filter(|n| seen.insert(n.1)).take(200).map(|n| n.1.to_string()).collect()
}

/// Files and folders a half-written path in quotes could mean: (name, is a folder). `typed` ends at the caret.
pub fn paths(typed: &str, file: &Path, root: Option<&Path>) -> Vec<(String, bool)> {
    let folder = match typed.rfind('/') {
        Some(i) => &typed[..i + 1],
        None => return Vec::new(),
    };
    let base = if folder.starts_with('.') { file.parent().map(Path::to_path_buf) } else if folder.starts_with('/') { None } else { root.map(Path::to_path_buf) };
    let Some(base) = base else { return Vec::new() };
    let mut out: Vec<(String, bool)> = std::fs::read_dir(base.join(folder)).into_iter().flatten().flatten().take(2000)
        .map(|e| (e.file_name().to_string_lossy().to_string(), e.path().is_dir()))
        .filter(|e| !e.0.starts_with('.') && e.0 != "node_modules")
        .collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    out
}

/// Where to look for how code goes on: files of the same kind, the closest first.
pub fn neighbours(files: &[String], file: &str, root: &Path) -> Vec<PathBuf> {
    let Some(ending) = file.rsplit('/').next().and_then(|n| n.rsplit_once('.')).map(|e| format!(".{}", e.1)) else { return Vec::new() };
    let shared = |other: &str| file.split('/').zip(other.split('/')).take_while(|(a, b)| a == b).count();
    let mut near: Vec<(usize, &String)> = files.iter().filter(|f| f.ends_with(&ending) && *f != file && !f.contains("vendor/") && !f.contains("node_modules/")).map(|f| (shared(f), f)).collect();
    near.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.len().cmp(&b.1.len())));
    near.into_iter().take(60).map(|f| root.join(f.1)).collect()
}

/// Splits into words, runs of spaces, and single signs.
fn pieces(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let same = |c: char| if is_word(first) { is_word(c) } else if first.is_whitespace() { c.is_whitespace() } else { false };
        let len = rest.char_indices().skip(1).find(|(_, c)| !same(*c)).map_or(rest.len(), |c| c.0);
        out.push(&rest[..len]);
        rest = &rest[len..];
    }
    out
}

/// Follows what most lines agree on, piece by piece, and stops where they part.
fn agree(ends: &[(&str, u32)]) -> (String, u32) {
    let mut lines: Vec<(Vec<&str>, u32)> = ends.iter().map(|(e, w)| (pieces(e), *w)).collect();
    let start: u32 = lines.iter().map(|l| l.1).sum();
    let mut out = String::new();
    let mut at = 0;
    let mut left = start;
    loop {
        let total: u32 = lines.iter().map(|l| l.1).sum();
        let mut votes: HashMap<Option<&str>, u32> = HashMap::new();
        for (line, weight) in &lines {
            *votes.entry(line.get(at).copied()).or_default() += weight;
        }
        let Some((Some(next), count)) = votes.into_iter().max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0))) else { break };
        // Each step must hold for most of those still in, and for a fair share of those it began with.
        if count * 5 < total * 3 || count * 3 < start {
            break;
        }
        out.push_str(next);
        left = count;
        lines.retain(|l| l.0.get(at) == Some(&next));
        at += 1;
    }
    (out, left)
}

/// How the line at `at` could go on, or how the next one starts if it is still empty.
pub fn rest_of_line(own: &str, at: usize, others: &[impl AsRef<str>]) -> Option<String> {
    let from = own[..at].rfind('\n').map_or(0, |i| i + 1);
    let line = &own[from..at];
    let typed = line.trim_start();
    let after = own[at..].split('\n').next().unwrap_or_default();
    // In the middle of a line only what closes brackets and quotes may follow.
    if !after.trim().chars().all(|c| ")]}\"'`;,".contains(c)) {
        return None;
    }
    let guess = if typed.is_empty() { next_line(own, from, others)? } else { same_line(own, at, typed, others)? };
    // What closes already stands after the caret.
    let guess = guess.strip_suffix(after.trim()).unwrap_or(&guess).trim_end();
    let known = own[at..].starts_with(guess);
    (guess.trim().chars().count() > 1 && !known && guess.len() < 160).then(|| guess.to_string())
}

/// The line above, without its indent.
fn above(text: &str, at: usize) -> &str {
    text[..at].rfind('\n').map_or("", |end| text[..end].rsplit('\n').next().unwrap_or_default().trim())
}

fn same_line(own: &str, at: usize, typed: &str, others: &[impl AsRef<str>]) -> Option<String> {
    let before_own = above(own, at);
    let parts = pieces(typed);
    let mut start = 0;
    // The longest beginning that was written before is the best witness.
    for (i, part) in parts.iter().enumerate() {
        let needle = &typed[start..];
        start += part.len();
        if part.trim().is_empty() {
            continue;
        }
        let words = parts[i..].iter().filter(|p| !p.trim().is_empty()).count();
        if needle.trim().len() < 4 || (i > 0 && words < 3) || i > 40 {
            continue;
        }
        let (mut ends, mut alikes): (Vec<(&str, u32)>, Vec<(&str, u32)>) = Default::default();
        for (text, weight, caret) in std::iter::once((own, 3, at)).chain(others.iter().map(|o| (o.as_ref(), 1, usize::MAX))) {
            for hit in memchr::memmem::find_iter(text.as_bytes(), needle.as_bytes()).take(300) {
                let end = hit + needle.len();
                let before = text[..hit].chars().next_back();
                if end == caret || (needle.starts_with(is_word) && before.is_some_and(is_word)) {
                    continue;
                }
                let line_start = text[..hit].rfind('\n').map_or(0, |n| n + 1);
                // The whole line so far must be a whole line so far there, too.
                if i == 0 && !text[line_start..hit].trim().is_empty() {
                    continue;
                }
                let rest = text[end..].split('\n').next().unwrap_or_default().trim_end();
                if !rest.is_empty() {
                    // What follows Lock() is Unlock(), however often RUnlock() occurs elsewhere.
                    let alike = i == 0 && before_own.len() > 3 && above(text, hit) == before_own;
                    ends.push((rest, weight));
                    if alike { alikes.push((rest, weight)) }
                }
            }
        }
        if ends.is_empty() {
            continue;
        }
        // Places with the same line above speak first; all of them together only when those cannot decide.
        for ends in [&alikes, &ends].into_iter().filter(|e| !e.is_empty()) {
            let (guess, votes) = agree(ends);
            // One witness is enough only for something long; a common start needs several.
            let sure = votes >= 6 || (votes >= 2 && words > 2) || (needle.len() >= 12 && words > 2);
            if sure && guess.trim().chars().count() > 1 {
                return Some(guess);
            }
        }
    }
    None
}

/// After a line that occurs elsewhere, what usually follows it.
fn next_line(own: &str, from: usize, others: &[impl AsRef<str>]) -> Option<String> {
    let previous = own[..from].trim_end_matches('\n').rsplit('\n').next()?.trim();
    // A blank line, or only a bracket, says nothing.
    if own[..from].ends_with("\n\n") || previous.chars().filter(|c| is_word(*c)).count() < 3 {
        return None;
    }
    let mut ends: Vec<(&str, u32)> = Vec::new();
    for (text, weight, caret) in std::iter::once((own, 2, from)).chain(others.iter().map(|o| (o.as_ref(), 1, usize::MAX))) {
        for hit in memchr::memmem::find_iter(text.as_bytes(), previous.as_bytes()).take(200) {
            let end = hit + previous.len();
            let line_start = text[..hit].rfind('\n').map_or(0, |n| n + 1);
            let mut rest = text[end..].split('\n');
            if !text[line_start..hit].trim().is_empty() || !rest.next().unwrap_or_default().trim().is_empty() || end + 1 == caret {
                continue;
            }
            if let Some(next) = rest.next().map(str::trim).filter(|n| !n.is_empty()) {
                ends.push((next, weight));
            }
        }
    }
    let (guess, votes) = agree(&ends);
    (votes >= 3 && guess.chars().filter(|c| is_word(*c)).count() > 1).then_some(guess)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guess(text: &str, others: &[&str]) -> Option<String> {
        let at = text.find('|').unwrap();
        rest_of_line(&text.replacen('|', "", 1), at, others)
    }

    const GO: &str = "func a() error {\n\tx, err := load(\"a\")\n\tif err != nil {\n\t\treturn fmt.Errorf(\"load: %w\", err)\n\t}\n\ty, err := save(x)\n\tif err != nil {\n\t\treturn fmt.Errorf(\"save: %w\", err)\n\t}\n";

    #[test]
    fn a_line_goes_on_as_it_did_before() {
        assert_eq!(guess(&format!("{GO}\tz, err := send(y)\n\tif err|"), &[]).as_deref(), Some(" != nil {"));
        // The two examples part at the text inside the quotes, so the guess stops there.
        assert_eq!(guess(&format!("{GO}\tif err != nil {{\n\t\treturn fmt|"), &[]).as_deref(), Some(".Errorf(\""));
        assert_eq!(guess(&format!("{GO}\tif err != nil {{\n\t\t|"), &[]).as_deref(), Some("return fmt.Errorf(\""));
        assert_eq!(guess("a\nlog.|\n", &["log.info(x)\n", "log.info(y)\n"]), None, "too little to go on");
        assert_eq!(guess("\tlog.info(re|)", &["  log.info(request.id)\n", " log.info(request.id)\n"]).as_deref(), Some("quest.id"));
        assert_eq!(guess("one two thr| five", &["one two three\none two three\n"]), None, "text follows");
    }

    #[test]
    fn the_line_above_decides_between_two_ways() {
        let read = "\ts.mu.RLock()\n\tdefer s.mu.RUnlock()\n".repeat(3);
        let text = format!("{read}\ts.mu.Lock()\n\tdefer s.mu.Unlock()\n{read}\n\ts.mu.");
        assert_eq!(guess(&format!("{text}Lock()\n\tdefer s.|"), &[]).as_deref(), Some("mu.Unlock()"));
        assert_eq!(guess(&format!("{text}RLock()\n\tdefer s.|"), &[]).as_deref(), Some("mu.RUnlock()"));
    }

    #[test]
    fn nearby_words_come_first() {
        assert_eq!(words("alpha beta gamma\nbe", 19, "be", 9), ["gamma", "beta", "alpha"]);
        assert_eq!(members("a.one(); b.two; a.three; a.", "a", 27), ["three", "one"]);
        assert_eq!(members("a.one(); c.", "c", 11), ["one"]);
    }
}
