//! Three-way merging: which side changed what, and which changes really collide.
use imara_diff::{Algorithm, Diff, InternedInput};
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// Only our text changed.
    Ours,
    Theirs,
    /// Both made the same change.
    Both,
    Conflict,
}

/// One changed stretch, as line ranges in the three texts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub side: Side,
    pub base: Range<u32>,
    pub ours: Range<u32>,
    pub theirs: Range<u32>,
}

/// Compares two sequences of tokens, giving ranges that differ.
fn changes<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<(Range<u32>, Range<u32>)> {
    let mut input = InternedInput::default();
    input.update_before(old.iter().copied());
    input.update_after(new.iter().copied());
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    diff.postprocess_no_heuristic(&input);
    diff.hunks().map(|h| (h.before, h.after)).collect()
}

/// The three-way comparison of any three token lists. Changes that touch are one change, as in git.
fn compare(base: &[&str], ours: &[&str], theirs: &[&str], touching: bool) -> Vec<Chunk> {
    let (a, b) = (changes(base, ours), changes(base, theirs));
    let (mut i, mut j) = (0, 0);
    // How far each side has drifted from the base so far.
    let (mut drift_a, mut drift_b) = (0i64, 0i64);
    let mut chunks = Vec::new();
    while i < a.len() || j < b.len() {
        let start = a.get(i).map_or(u32::MAX, |c| c.0.start).min(b.get(j).map_or(u32::MAX, |c| c.0.start));
        let mut end = start;
        let (first_a, first_b) = (i, j);
        let (before_a, before_b) = (drift_a, drift_b);
        loop {
            // Two insertions at one spot always meet; neighbours meet only when `touching`.
            let meets = |c: &(Range<u32>, Range<u32>), end: u32, fresh: bool| {
                fresh && c.0.start == start || c.0.start < end || (touching && c.0.start == end) || (c.0.start == end && c.0.is_empty() && end == start)
            };
            if let Some(c) = a.get(i).filter(|c| meets(c, end, i == first_a)) {
                end = end.max(c.0.end);
                drift_a += c.1.len() as i64 - c.0.len() as i64;
                i += 1;
            } else if let Some(c) = b.get(j).filter(|c| meets(c, end, j == first_b)) {
                end = end.max(c.0.end);
                drift_b += c.1.len() as i64 - c.0.len() as i64;
                j += 1;
            } else {
                break;
            }
        }
        let map = |before: i64, after: i64| (start as i64 + before) as u32..(end as i64 + after) as u32;
        let (ours_range, theirs_range) = (map(before_a, drift_a), map(before_b, drift_b));
        let same = ours[ours_range.start as usize..ours_range.end as usize] == theirs[theirs_range.start as usize..theirs_range.end as usize];
        let side = match (i > first_a, j > first_b) {
            (true, false) => Side::Ours,
            (false, true) => Side::Theirs,
            _ if same => Side::Both,
            _ => Side::Conflict,
        };
        chunks.push(Chunk { side, base: start..end, ours: ours_range, theirs: theirs_range });
    }
    chunks
}

pub fn lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

pub fn chunks(base: &str, ours: &str, theirs: &str) -> Vec<Chunk> {
    compare(&lines(base), &lines(ours), &lines(theirs), true)
}

/// Words, runs of spaces, and single symbols.
fn words(text: &str) -> Vec<&str> {
    let kind = |c: char| if c.is_alphanumeric() || c == '_' { 0 } else if c == ' ' || c == '\t' { 1 } else { 2 };
    let mut out = Vec::new();
    let mut start = 0;
    let mut last = None;
    for (i, c) in text.char_indices() {
        if last.is_some_and(|l| l != kind(c) || l == 2) {
            out.push(&text[start..i]);
            start = i;
        }
        last = Some(kind(c));
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// Merges a conflict word by word. None unless the two sides changed clearly separate words.
pub fn simple(base: &str, ours: &str, theirs: &str) -> Option<String> {
    let squeeze = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
    // One side only re-indented what the other changed.
    if squeeze(ours) == squeeze(base) && !base.trim().is_empty() {
        return Some(theirs.to_string());
    }
    if squeeze(theirs) == squeeze(base) && !base.trim().is_empty() {
        return Some(ours.to_string());
    }
    if base.trim().is_empty() {
        return None;
    }
    let (b, o, t) = (words(base), words(ours), words(theirs));
    let chunks = compare(&b, &o, &t, true);
    if chunks.iter().any(|c| c.side == Side::Conflict) {
        return None;
    }
    let mut out = String::new();
    let mut at = 0;
    for c in &chunks {
        out.extend(b[at..c.base.start as usize].iter().copied());
        let (list, range) = if c.side == Side::Theirs { (&t, &c.theirs) } else { (&o, &c.ours) };
        out.extend(list[range.start as usize..range.end as usize].iter().copied());
        at = c.base.end as usize;
    }
    out.extend(b[at..].iter().copied());
    Some(out)
}

/// Joins changes that only touch, which git calls a conflict. None when they overlap.
pub fn apart(base: &[&str], ours: &[&str], theirs: &[&str]) -> Option<String> {
    let chunks = compare(base, ours, theirs, false);
    if base.is_empty() || chunks.iter().any(|c| c.side == Side::Conflict) {
        return None;
    }
    let (mut out, mut at) = (String::new(), 0);
    for c in &chunks {
        out.extend(base[at..c.base.start as usize].iter().copied());
        let (list, range) = if c.side == Side::Theirs { (theirs, &c.theirs) } else { (ours, &c.ours) };
        out.extend(list[range.start as usize..range.end as usize].iter().copied());
        at = c.base.end as usize;
    }
    out.extend(base[at..].iter().copied());
    Some(out)
}

/// Byte ranges that differ inside two versions of the same lines. Empty when nearly everything did.
pub fn inline(old: &str, new: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    if old.len() + new.len() > 20_000 {
        return Default::default();
    }
    let (a, b) = (words(old), words(new));
    let found = changes(&a, &b);
    let spans = |tokens: &[&str], ranges: Vec<Range<u32>>| {
        let mut starts = vec![0];
        tokens.iter().for_each(|t| starts.push(starts.last().unwrap() + t.len()));
        ranges.into_iter().map(|r| starts[r.start as usize]..starts[r.end as usize]).filter(|r| !r.is_empty()).collect::<Vec<_>>()
    };
    let left = spans(&a, found.iter().map(|c| c.0.clone()).collect());
    let right = spans(&b, found.iter().map(|c| c.1.clone()).collect());
    let share = |spans: &[Range<usize>], len: usize| spans.iter().map(|r| r.len()).sum::<usize>() as f32 / len.max(1) as f32;
    if share(&left, old.trim().len()) > 0.75 && share(&right, new.trim().len()) > 0.75 {
        return Default::default();
    }
    (left, right)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separate_changes_do_not_collide() {
        let found = chunks("a\nb\nc\nd\ne\n", "A\nb\nc\nd\ne\n", "a\nb\nc\nd\nE\nf\n");
        assert_eq!(found, vec![
            Chunk { side: Side::Ours, base: 0..1, ours: 0..1, theirs: 0..1 },
            Chunk { side: Side::Theirs, base: 4..5, ours: 4..5, theirs: 4..6 },
        ]);
    }

    #[test]
    fn overlapping_changes_collide_once() {
        let found = chunks("a\nb\nc\nd\n", "a\nX\nY\nZ\nd\n", "a\nb\nQ\nd\n");
        assert_eq!(found, vec![Chunk { side: Side::Conflict, base: 1..3, ours: 1..4, theirs: 1..3 }]);
        // The same edit twice is not a conflict, and two insertions at one place are.
        assert_eq!(chunks("a\n", "b\n", "b\n")[0].side, Side::Both);
        assert_eq!(chunks("a\nz\n", "a\n1\nz\n", "a\n2\nz\n"), vec![Chunk { side: Side::Conflict, base: 1..1, ours: 1..2, theirs: 1..2 }]);
    }

    #[test]
    fn words_merge_when_they_are_apart() {
        let base = "func Add(id string, n int) error {\n";
        assert_eq!(
            simple(base, "func Add(ctx Context, id string, n int) error {\n", "func Add(id string, n int) (int, error) {\n").as_deref(),
            Some("func Add(ctx Context, id string, n int) (int, error) {\n")
        );
        assert_eq!(simple(base, "func Put(id string, n int) error {\n", "func Set(id string, n int) error {\n"), None);
        assert_eq!(simple("  a(b)\n", "    a(b)\n", "  a(c)\n").as_deref(), Some("  a(c)\n"));
        assert_eq!(simple("", "one\n", "two\n"), None);
    }

    /// Every chunk list must rebuild each side exactly, whatever the input.
    #[test]
    fn chunks_account_for_every_line() {
        let mut seed = 7u32;
        let mut next = |n: u32| { seed = seed.wrapping_mul(1664525).wrapping_add(1013904223); (seed >> 16) % n };
        for _ in 0..400 {
            let base: Vec<String> = (0..next(14)).map(|_| format!("{}\n", next(5))).collect();
            let mut vary = || {
                let mut v = base.clone();
                for _ in 0..next(5) {
                    let at = next(v.len() as u32 + 1) as usize;
                    if next(2) == 0 || at == v.len() { v.insert(at, format!("n{}\n", next(4))) } else { v.remove(at); }
                }
                v.concat()
            };
            let (ours, theirs, base) = (vary(), vary(), base.concat());
            let (b, o, t) = (lines(&base), lines(&ours), lines(&theirs));
            for pick_ours in [true, false] {
                let (mut out, mut at) = (String::new(), 0usize);
                for c in chunks(&base, &ours, &theirs) {
                    out.extend(b[at..c.base.start as usize].iter().copied());
                    let (list, r) = if pick_ours { (&o, c.ours) } else { (&t, c.theirs) };
                    out.extend(list[r.start as usize..r.end as usize].iter().copied());
                    at = c.base.end as usize;
                }
                out.extend(b[at..].iter().copied());
                assert_eq!(out, if pick_ours { ours.clone() } else { theirs.clone() });
            }
        }
    }
}
