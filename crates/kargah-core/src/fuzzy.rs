//! Name matching for Search Everywhere: initials ("gsn" finds getStreamName), prefixes and plain
//! substrings, best first.

/// One bit per letter, one for digits and one for the rest. If the query has a bit the candidate
/// lacks, it cannot match, and most candidates are rejected on this alone.
pub fn mask(text: &str) -> u32 {
    text.bytes().fold(0, |mask, b| {
        mask | match b.to_ascii_lowercase() {
            c @ b'a'..=b'z' => 1 << (c - b'a'),
            b'0'..=b'9' => 1 << 26,
            _ => 1 << 27,
        }
    })
}

/// Score and matched byte positions, or None. Higher is better.
pub fn matches(query: &str, candidate: &str) -> Option<(i32, Vec<usize>)> {
    if query.is_empty() {
        return Some((0, Vec::new()));
    }
    let (q, c) = (query.as_bytes(), candidate.as_bytes());
    if q.len() > c.len() {
        return None;
    }
    let same = |a: u8, b: u8| a.eq_ignore_ascii_case(&b);
    let is_start = |i: usize| {
        i == 0
            || !c[i - 1].is_ascii_alphanumeric()
            || (c[i].is_ascii_uppercase() && !c[i - 1].is_ascii_uppercase())
            || (c[i].is_ascii_digit() && !c[i - 1].is_ascii_digit())
            || (c[i].is_ascii_uppercase() && c.get(i + 1).is_some_and(|n| n.is_ascii_lowercase()))
    };
    // A contiguous run beats everything else.
    let mut best: Option<(i32, usize)> = None;
    for start in 0..=c.len() - q.len() {
        if (0..q.len()).all(|k| same(q[k], c[start + k])) {
            let exact_case = (0..q.len()).filter(|&k| q[k] == c[start + k]).count() as i32;
            let mut score = 1000 + exact_case * 2 - start as i32;
            if start == 0 {
                score += 400;
            } else if is_start(start) {
                score += 250;
            }
            if q.len() == c.len() {
                score += 600;
            }
            if best.is_none_or(|(s, _)| score > s) {
                best = Some((score, start));
            }
        }
    }
    let length_penalty = (c.len() as i32 - q.len() as i32).min(80);
    if let Some((score, start)) = best {
        return Some((score - length_penalty, (start..start + q.len()).collect()));
    }
    // Otherwise match word starts, continuing a run where possible.
    fn walk(q: &[u8], c: &[u8], from: usize, starts: &dyn Fn(usize) -> bool, out: &mut Vec<usize>, budget: &mut u32) -> bool {
        let Some(&want) = q.first() else { return true };
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        if let Some(&last) = out.last()
            && last + 1 < c.len()
            && c[last + 1].eq_ignore_ascii_case(&want)
        {
            out.push(last + 1);
            if walk(&q[1..], c, last + 2, starts, out, budget) {
                return true;
            }
            out.pop();
        }
        for i in from..c.len() {
            if c[i].eq_ignore_ascii_case(&want) && starts(i) {
                out.push(i);
                if walk(&q[1..], c, i + 1, starts, out, budget) {
                    return true;
                }
                out.pop();
            }
        }
        false
    }
    let mut positions = Vec::with_capacity(q.len());
    let mut budget = 400;
    if !walk(q, c, 0, &is_start, &mut positions, &mut budget) {
        return None;
    }
    let runs = positions.windows(2).filter(|w| w[1] == w[0] + 1).count() as i32;
    let first = positions[0] as i32;
    Some((500 + runs * 20 - first * 2 - length_penalty, positions))
}

/// Matches a path: the file name counts most, and "dir/name" queries may match folders too.
pub fn matches_path(query: &str, path: &str) -> Option<(i32, Vec<usize>)> {
    let name_at = path.rfind('/').map_or(0, |i| i + 1);
    if !query.contains('/')
        && let Some((score, positions)) = matches(query, &path[name_at..])
    {
        let depth = path.bytes().filter(|&b| b == b'/').count() as i32;
        return Some((score + 200 - depth * 3, positions.into_iter().map(|p| p + name_at).collect()));
    }
    let (score, positions) = matches(query, path)?;
    Some((score - 200, positions))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_like_people_expect() {
        let score = |q, c| matches(q, c).map(|m| m.0);
        assert!(score("gsn", "getStreamName").is_some());
        assert!(score("GetStr", "GetStream") > score("GetStr", "forgetStream"));
        assert!(score("pod", "Pod") > score("pod", "PodSpec"));
        assert!(score("pod", "PodSpec") > score("pod", "newPod"));
        assert!(score("xyz", "getStreamName").is_none());
        assert_eq!(matches("sn", "stream_name").unwrap().1, vec![0, 7]);
        assert!(matches_path("cmd/main", "cmd/main.go").is_some());
    }
}
