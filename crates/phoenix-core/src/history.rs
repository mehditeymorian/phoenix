//! Local history: what files looked like at each save, whoever wrote them. It makes saving by itself safe, and
//! it works without Git. Kept for a week beside the index, never in the project.
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const DAYS: u64 = 7;
/// Saves closer together than this become one entry, so typing does not fill the list.
const TOGETHER: u64 = 60;
const LARGEST: usize = 1 << 20;
const EACH: usize = 100;

#[derive(Debug, Clone, PartialEq)]
pub struct Version {
    /// Milliseconds since 1970.
    pub at: u64,
    /// What caused it, when known, such as `Before the agent's changes`.
    pub why: String,
    file: PathBuf,
}

impl Version {
    pub fn text(&self) -> std::io::Result<String> {
        std::fs::read_to_string(&self.file)
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn folder(root: &Path, path: &Path) -> PathBuf {
    crate::paths::project_cache(root).join("history").join(crate::paths::project_key(path))
}

/// Versions of a file, the latest first.
pub fn versions(root: &Path, path: &Path) -> Vec<Version> {
    let mut list: Vec<Version> = std::fs::read_dir(folder(root, path))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let (at, why) = name.split_once(' ').unwrap_or((&name, ""));
            Some(Version { at: at.parse().ok()?, why: why.to_string(), file: e.path() })
        })
        .collect();
    list.sort_by_key(|v| std::cmp::Reverse(v.at));
    list
}

/// Records `text` as the state of a file. `why` marks a moment worth finding again; those are never joined.
pub fn record(root: &Path, path: &Path, text: &str, why: &str) {
    record_at(root, path, text, why, now());
}

fn record_at(root: &Path, path: &Path, text: &str, why: &str, at: u64) {
    if text.len() > LARGEST {
        return;
    }
    let dir = folder(root, path);
    let list = versions(root, path);
    if list.first().is_some_and(|v| v.text().is_ok_and(|t| t == text)) {
        return;
    }
    // Two states can come in the same millisecond: what was there, and what replaced it.
    let at = list.first().map_or(at, |v| at.max(v.at + 1));
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    // The first save of a burst has the oldest text worth keeping, which came before it. So the newest entry of
    // the burst is the one that gives way, and never the only one.
    if let [last, before, ..] = &list[..]
        && last.why.is_empty()
        && why.is_empty()
        && at.saturating_sub(before.at) < TOGETHER * 1000
    {
        let _ = std::fs::remove_file(&last.file);
    }
    let why: String = why.chars().filter(|c| *c != '/').take(80).collect();
    let _ = std::fs::write(dir.join(format!("{at} {why}").trim_end()), text);
    let oldest = at.saturating_sub(DAYS * 24 * 3600 * 1000);
    for (i, version) in list.iter().enumerate() {
        if i + 1 >= EACH || version.at < oldest {
            let _ = std::fs::remove_file(&version.file);
        }
    }
}

/// Drops files nobody touched for a week.
pub fn tidy(root: &Path) {
    let oldest = SystemTime::now() - std::time::Duration::from_secs(DAYS * 24 * 3600);
    for entry in std::fs::read_dir(crate::paths::project_cache(root).join("history")).into_iter().flatten().flatten() {
        if entry.metadata().and_then(|m| m.modified()).is_ok_and(|t| t < oldest) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_what_matters() {
        let root = std::env::temp_dir().join(format!("phoenix-test-history-{}", std::process::id()));
        let file = root.join("a.txt");
        let day = 24 * 3600 * 1000;
        let start = 100 * day;
        let texts = || versions(&root, &file).iter().map(|v| v.text().unwrap()).collect::<Vec<_>>();
        record_at(&root, &file, "original", "", start);
        for i in 1..20 {
            record_at(&root, &file, &format!("typing {i}"), "", start + i * 2000);
        }
        assert_eq!(texts(), ["typing 19", "original"]);
        let twin = root.join("b.txt");
        record_at(&root, &twin, "old", "", start);
        record_at(&root, &twin, "new", "", start);
        assert_eq!(versions(&root, &twin).len(), 2);
        record_at(&root, &file, "typing 19", "", start + 50_000);
        assert_eq!(texts().len(), 2);
        record_at(&root, &file, "agent", "Before the agent's changes", start + 51_000);
        record_at(&root, &file, "later", "", start + 200_000);
        assert_eq!(texts(), ["later", "agent", "typing 19", "original"]);
        assert_eq!(versions(&root, &file)[1].why, "Before the agent's changes");
        record_at(&root, &file, "next week", "", start + 8 * day);
        assert_eq!(texts(), ["next week"]);
        let _ = std::fs::remove_dir_all(crate::paths::project_cache(&root));
    }
}
