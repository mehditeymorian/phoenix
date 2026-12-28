//! The project index: every file name, every declaration, and a trigram index of all text.
//!
//! It is built once, kept on disk as immutable shards, and only ever told about files that changed. On
//! open, files are compared by size and modification time; a project that did not change does no work. When a
//! language is added, updated or removed, only its own files are read again. Every run says why it was needed.
pub mod shard;

use crate::pack::{Registry, Stamp};
use crate::syntax::{self, SymbolKind};
use anyhow::Result;
use parking_lot::{Mutex, RwLock};
use shard::{Entry, Shard};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const VERSION: u32 = 2;
/// Past runs worth remembering.
const HISTORY: usize = 40;
/// Source text per shard. Bounds the memory each indexing thread needs.
const SHARD_BYTES: u64 = 8 << 20;
const SHARD_FILES: usize = 4000;
const MAX_TEXT: u64 = 4 << 20;
const MAX_PARSE: usize = 1 << 20;

/// Always skipped, whether or not a .gitignore mentions them.
const SKIP_DIRS: [&str; 9] =
    [".git", ".hg", ".svn", "node_modules", ".idea", ".venv", "__pycache__", ".gradle", ".DS_Store"];

#[derive(Clone)]
struct Live {
    shard: Arc<Shard>,
    /// Files replaced or removed since the shard was written.
    dead: Arc<HashSet<u32>>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stats {
    pub files: usize,
    pub symbols: usize,
    pub disk_bytes: usize,
    pub shards: usize,
}

#[derive(Debug, Clone, Default)]
pub struct Update {
    pub scanned: usize,
    pub indexed: usize,
    pub removed: usize,
    pub elapsed: Duration,
}

/// A finished run, for telling the user what the index has been doing.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    /// Seconds since 1970.
    pub at: u64,
    pub why: String,
    pub files: usize,
    pub took: Duration,
}

/// What the index is doing now.
#[derive(Debug, Clone, PartialEq)]
pub struct Activity {
    pub why: String,
    pub done: usize,
    pub total: usize,
    pub paused: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SymbolHit {
    pub name: String,
    pub container: String,
    pub kind: SymbolKind,
    pub path: String,
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub score: i32,
    pub positions: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileHit {
    pub path: String,
    pub score: i32,
    pub positions: Vec<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct TextQuery {
    pub pattern: String,
    pub regex: bool,
    pub case_sensitive: bool,
    pub whole_word: bool,
    /// Comma-separated globs, such as `*.go, !*_test.go`.
    pub file_mask: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextHit {
    pub path: String,
    pub line: u32,
    /// The line, without its newline, shortened when very long.
    pub text: String,
    pub range: Range<usize>,
}

pub struct Index {
    pub root: PathBuf,
    dir: PathBuf,
    packs: Arc<Registry>,
    live: RwLock<Vec<Live>>,
    writer: Mutex<u64>,
    generation: AtomicU64,
    /// Files left to index, for the status bar.
    pending: AtomicUsize,
    total: AtomicUsize,
    busy: AtomicBool,
    stop: AtomicBool,
    paused: AtomicBool,
    /// The languages that the symbols on disk were made with.
    languages: Mutex<BTreeMap<String, Stamp>>,
    /// Reasons found but not yet acted on, then the reason for the run in progress.
    why: Mutex<Vec<String>>,
    now: Mutex<String>,
    saving: Mutex<()>,
}

impl Index {
    /// Opens the stored index. Queries work at once against whatever is on disk; call `refresh` on a
    /// background thread to catch up.
    pub fn open(root: &Path, packs: Arc<Registry>) -> Arc<Self> {
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let dir = crate::paths::project_cache(&root).join("index");
        let _ = std::fs::create_dir_all(&dir);
        let (mut live, mut next, mut why, mut languages) = (Vec::new(), 0, Vec::new(), BTreeMap::new());
        match read_state(&dir) {
            Ok(state) => {
                for (name, dead) in state.shards {
                    if let Ok(shard) = Shard::open(&dir.join(&name)) {
                        next = next.max(name.trim_end_matches(".shard").parse::<u64>().unwrap_or(0) + 1);
                        live.push(Live { shard: Arc::new(shard), dead: Arc::new(dead) });
                    }
                }
                languages = state.languages;
                why.extend(state.unfinished);
            }
            Err(reason) => {
                for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten().filter(|e| e.file_name() != "history") {
                    let _ = std::fs::remove_file(entry.path());
                }
                why.push(reason.to_string());
            }
        }
        Arc::new(Self {
            root,
            dir,
            packs,
            live: RwLock::new(live),
            writer: Mutex::new(next),
            generation: AtomicU64::new(1),
            pending: AtomicUsize::new(0),
            total: AtomicUsize::new(0),
            busy: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            languages: Mutex::new(languages),
            why: Mutex::new(why),
            now: Mutex::default(),
            saving: Mutex::default(),
        })
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Asks running work to finish early. Used when the project closes.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    /// Work ends within a file or two and keeps what it has done. After `resume`, `refresh` does the rest.
    /// Files you save are still followed.
    pub fn pause(&self) {
        self.paused.store(true, Ordering::Release);
    }

    pub fn resume(&self) {
        self.paused.store(false, Ordering::Release);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    fn halted(&self) -> bool {
        self.stop.load(Ordering::Acquire) || self.is_paused()
    }

    pub fn activity(&self) -> Option<Activity> {
        let paused = self.is_paused();
        if !paused && !self.busy.load(Ordering::Acquire) {
            return None;
        }
        let (total, pending) = (self.total.load(Ordering::Acquire), self.pending.load(Ordering::Acquire));
        Some(Activity { why: self.now.lock().clone(), done: total.saturating_sub(pending), total, paused })
    }

    /// Past runs, the latest first.
    pub fn history(&self) -> Vec<Run> {
        let text = std::fs::read_to_string(self.dir.join("history")).unwrap_or_default();
        let read = |line: &str| {
            let mut parts = line.splitn(4, '\t');
            Some(Run { at: parts.next()?.parse().ok()?, files: parts.next()?.parse().ok()?, took: Duration::from_millis(parts.next()?.parse().ok()?), why: parts.next()?.to_string() })
        };
        text.lines().rev().filter_map(read).collect()
    }

    fn remember(&self, why: &str, files: usize, took: Duration) {
        let path = self.dir.join("history");
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let mut lines: Vec<&str> = text.lines().collect();
        let at = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let new = format!("{at}\t{files}\t{}\t{why}", took.as_millis());
        lines.push(&new);
        let _ = std::fs::write(path, lines[lines.len().saturating_sub(HISTORY)..].join("\n") + "\n");
    }

    /// Throws everything away, so the next refresh reads every file.
    pub fn forget(&self) {
        let _writer = self.writer.lock();
        for l in self.live.write().drain(..) {
            let _ = std::fs::remove_file(&l.shard.path);
        }
        self.languages.lock().clear();
        *self.why.lock() = vec!["You asked for a new index".into()];
    }

    fn snapshot(&self) -> Vec<Live> {
        self.live.read().clone()
    }

    pub fn stats(&self) -> Stats {
        let live = self.snapshot();
        Stats {
            files: live.iter().map(|l| l.shard.files().len() - l.dead.len()).sum(),
            symbols: live.iter().map(|l| l.shard.symbols().len()).sum(),
            disk_bytes: live.iter().map(|l| l.shard.bytes()).sum(),
            shards: live.len(),
        }
    }

    /// Compares the whole project with the index and indexes only what differs. `when` ends the sentence
    /// "12 files changed …" for the user.
    pub fn refresh(&self, when: &str) -> Result<Update> {
        let mut writer = self.writer.lock();
        if self.halted() {
            return Ok(Update::default());
        }
        self.pending.store(0, Ordering::Release);
        self.total.store(0, Ordering::Release);
        self.now.lock().clear();
        self.busy.store(true, Ordering::Release);
        let result = self.refresh_locked(&mut writer, when);
        self.busy.store(false, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
        result
    }

    /// Marks the files of languages that were added, updated or removed since they were indexed.
    /// Gives how many files that is.
    fn follow_languages(&self) -> usize {
        let current = self.packs.stamps();
        let mut known = self.languages.lock();
        let mut all = 0;
        if *known == current {
            return all;
        }
        let ids: std::collections::BTreeSet<&String> = known.keys().chain(current.keys()).collect();
        let mut live = self.live.write();
        for id in ids {
            let (old, new) = (known.get(id), current.get(id));
            if old == new {
                continue;
            }
            let mut count = 0;
            for l in live.iter_mut() {
                let mine: Vec<u32> = (0..l.shard.files().len() as u32)
                    .filter(|f| !l.dead.contains(f) && [old, new].into_iter().flatten().any(|s| s.covers(l.shard.file_path(*f))))
                    .collect();
                if !mine.is_empty() {
                    count += mine.len();
                    Arc::make_mut(&mut l.dead).extend(mine);
                }
            }
            all += count;
            if count > 0 {
                let name = &new.or(old).unwrap().name;
                let verb = match (old, new) { (None, _) => "added", (_, None) => "removed", _ => "updated" };
                self.why.lock().push(format!("{name} was {verb}"));
            }
        }
        *known = current;
        all
    }

    fn refresh_locked(&self, next: &mut u64, when: &str) -> Result<Update> {
        let started = Instant::now();
        let marked = self.follow_languages();
        let live = self.snapshot();
        let mut seen: Vec<HashSet<u32>> = live.iter().map(|_| HashSet::new()).collect();
        let mut stale = Vec::new();
        let mut scanned = 0;
        for file in walk(&self.root) {
            if self.halted() {
                return Ok(Update::default());
            }
            scanned += 1;
            let known = live.iter().enumerate().find_map(|(i, l)| {
                let id = l.shard.find(&file.path)?;
                let record = l.shard.files()[id as usize];
                (!l.dead.contains(&id) && record.modified == file.modified && record.size == file.size as u32)
                    .then_some((i, id))
            });
            match known {
                Some((shard, id)) => {
                    seen[shard].insert(id);
                }
                None => stale.push(file),
            }
        }
        let mut removed = 0;
        {
            let mut current = self.live.write();
            for (l, seen) in current.iter_mut().zip(&seen) {
                let dead: HashSet<u32> =
                    (0..l.shard.files().len() as u32).filter(|id| !seen.contains(id)).collect();
                removed += dead.len().saturating_sub(l.dead.len());
                l.dead = Arc::new(dead);
            }
        }
        let indexed = stale.len();
        let reasons = std::mem::take(&mut *self.why.lock());
        if indexed > 0 {
            let others = indexed.saturating_sub(marked);
            let why = match reasons.is_empty() {
                true => describe(&stale, when),
                false if marked > 0 && others > 0 => format!("{}, and {others} other file{} changed {when}", reasons.join(", "), if others == 1 { "" } else { "s" }),
                false => reasons.join(", "),
            };
            *self.now.lock() = why.clone();
            self.build(stale, next, true)?;
            let left = self.pending.load(Ordering::Acquire);
            if self.halted() && left > 0 {
                // The rest of the job keeps its reason, also after a restart.
                *self.why.lock() = vec![why];
                self.save()?;
                return Ok(Update { scanned, indexed: indexed - left.min(indexed), removed, elapsed: started.elapsed() });
            }
            self.remember(&why, indexed, started.elapsed());
        }
        self.now.lock().clear();
        self.tidy(next)?;
        self.save()?;
        Ok(Update { scanned, indexed, removed, elapsed: started.elapsed() })
    }

    /// Re-reads specific files after they were saved, created or deleted.
    pub fn update(&self, paths: &[PathBuf]) -> Result<usize> {
        let mut writer = self.writer.lock();
        let mut files = Vec::new();
        let mut changed = 0;
        for path in paths {
            let Ok(relative) = path.strip_prefix(&self.root) else { continue };
            let relative = relative.to_string_lossy().replace('\\', "/");
            let entry = std::fs::metadata(path).ok().filter(|m| m.is_file()).map(|m| found(relative.clone(), &m));
            let mut current = self.live.write();
            let mut same = false;
            for l in current.iter_mut() {
                if let Some(id) = l.shard.find(&relative).filter(|id| !l.dead.contains(id)) {
                    let record = l.shard.files()[id as usize];
                    if entry.as_ref().is_some_and(|e| e.modified == record.modified && e.size as u32 == record.size) {
                        same = true;
                    } else {
                        Arc::make_mut(&mut l.dead).insert(id);
                        changed += 1;
                    }
                }
            }
            if !same && let Some(entry) = entry {
                files.push(entry);
                changed += 1;
            }
        }
        if !files.is_empty() {
            self.build(files, &mut writer, false)?;
        }
        if changed > 0 {
            self.tidy(&mut writer)?;
            self.save()?;
            self.generation.fetch_add(1, Ordering::AcqRel);
        }
        Ok(changed)
    }

    /// A long run can be paused, reports progress, and saves as it goes. A few saved files just get done.
    fn build(&self, files: Vec<Found>, next: &mut u64, long: bool) -> Result<()> {
        let mut chunks: Vec<Vec<Found>> = vec![Vec::new()];
        let mut bytes = 0;
        for file in files {
            if bytes > SHARD_BYTES || chunks.last().unwrap().len() >= SHARD_FILES {
                chunks.push(Vec::new());
                bytes = 0;
            }
            bytes += file.size.min(MAX_TEXT);
            chunks.last_mut().unwrap().push(file);
        }
        let total: usize = chunks.iter().map(Vec::len).sum();
        if long {
            self.total.store(total, Ordering::Release);
            self.pending.store(total, Ordering::Release);
        }
        let halted = || if long { self.halted() } else { self.stop.load(Ordering::Acquire) };
        let first = *next;
        *next += chunks.len() as u64;
        let queue = Mutex::new(chunks.into_iter().enumerate().collect::<Vec<_>>());
        queue.lock().reverse();
        let failure = Mutex::new(None);
        let workers = worker_count().min(queue.lock().len()).max(1);
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    background_priority();
                    let mut grams = TrigramSet::default();
                    loop {
                        let Some((number, chunk)) = queue.lock().pop() else { break };
                        let mut entries = Vec::with_capacity(chunk.len());
                        for file in chunk {
                            if halted() {
                                break;
                            }
                            entries.push(self.read_entry(file, &mut grams));
                            if long {
                                self.pending.fetch_sub(1, Ordering::AcqRel);
                            }
                        }
                        if entries.is_empty() {
                            break;
                        }
                        let path = self.dir.join(format!("{}.shard", first + number as u64));
                        match shard::write(&path, entries).and_then(|_| Shard::open(&path)) {
                            // Published one by one, so search improves while indexing runs.
                            Ok(shard) => {
                                self.live.write().push(Live { shard: Arc::new(shard), dead: Default::default() });
                                self.generation.fetch_add(1, Ordering::AcqRel);
                                // So a run that is cut short goes on where it was.
                                if long && let Err(error) = self.save() {
                                    log::warn!("index: {error:#}");
                                }
                            }
                            Err(error) => *failure.lock() = Some(error),
                        }
                    }
                });
            }
        });
        match failure.into_inner() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn read_entry(&self, file: Found, grams: &mut TrigramSet) -> Entry {
        let mut entry = Entry {
            path: file.path,
            modified: file.modified,
            size: file.size as u32,
            symbols: Vec::new(),
            trigrams: Vec::new(),
        };
        if file.size == 0 || file.size > MAX_TEXT {
            return entry;
        }
        let path = self.root.join(&entry.path);
        let Ok(bytes) = std::fs::read(&path) else { return entry };
        if memchr::memchr(0, &bytes[..bytes.len().min(8192)]).is_some() {
            return entry;
        }
        entry.trigrams = grams.collect(&bytes);
        if bytes.len() <= MAX_PARSE
            && let Some(pack) = self.packs.load_for_path(&path)
            && pack.symbols.is_some()
            && let Ok(text) = std::str::from_utf8(&bytes)
            && let Some(tree) = syntax::parse(&pack, text, None)
        {
            entry.symbols = syntax::symbols(&pack, &tree, text);
        }
        entry
    }

    /// Folds many small shards, and shards that are mostly out of date, into fresh ones.
    fn tidy(&self, next: &mut u64) -> Result<()> {
        let live = self.snapshot();
        let small = live.iter().filter(|l| l.shard.bytes() < 1 << 20).count();
        let retire: Vec<&Live> = live
            .iter()
            .filter(|l| {
                let files = l.shard.files().len();
                l.dead.len() == files || l.dead.len() * 3 > files || (small > 12 && l.shard.bytes() < 1 << 20)
            })
            .collect();
        if retire.is_empty() {
            return Ok(());
        }
        let names: HashSet<PathBuf> = retire.iter().map(|l| l.shard.path.clone()).collect();
        // Copied from the old shards. The files themselves are not read again.
        let mut fresh = Vec::new();
        let mut write = |entries: Vec<Entry>| -> Result<()> {
            let path = self.dir.join(format!("{next}.shard"));
            *next += 1;
            shard::write(&path, entries)?;
            fresh.push(Live { shard: Arc::new(Shard::open(&path)?), dead: Default::default() });
            Ok(())
        };
        let (mut batch, mut bytes) = (Vec::new(), 0);
        for l in &retire {
            for entry in l.shard.entries(&l.dead) {
                bytes += (entry.size as u64).min(MAX_TEXT);
                batch.push(entry);
                if bytes > SHARD_BYTES || batch.len() >= SHARD_FILES {
                    write(std::mem::take(&mut batch))?;
                    bytes = 0;
                }
            }
        }
        if !batch.is_empty() {
            write(batch)?;
        }
        {
            let mut live = self.live.write();
            live.retain(|l| !names.contains(&l.shard.path));
            live.extend(fresh);
        }
        self.save()?;
        for name in names {
            let _ = std::fs::remove_file(name);
        }
        Ok(())
    }

    fn save(&self) -> Result<()> {
        let _one = self.saving.lock();
        let mut out = format!("{VERSION}\n");
        for (id, l) in self.languages.lock().iter() {
            out.push_str(&format!("language\t{id}\t{}\t{}\t{}\n", l.hash, l.name, l.files.join("|")));
        }
        let unfinished = if self.busy.load(Ordering::Acquire) { self.now.lock().clone() } else { self.why.lock().join(", ") };
        if !unfinished.is_empty() {
            out.push_str(&format!("unfinished\t{unfinished}\n"));
        }
        for l in self.snapshot() {
            let name = l.shard.path.file_name().unwrap_or_default().to_string_lossy().to_string();
            let mut dead: Vec<u32> = l.dead.iter().copied().collect();
            dead.sort_unstable();
            let dead: Vec<String> = dead.iter().map(u32::to_string).collect();
            out.push_str(&format!("shard\t{name}\t{}\n", dead.join(",")));
        }
        let path = self.dir.join("state");
        std::fs::write(path.with_extension("tmp"), out)?;
        std::fs::rename(path.with_extension("tmp"), path)?;
        Ok(())
    }

    // ---------------------------------------------------------------- queries

    pub fn files(&self) -> Vec<String> {
        let mut files: Vec<String> = Vec::new();
        for l in self.snapshot() {
            files.extend(
                (0..l.shard.files().len() as u32)
                    .filter(|id| !l.dead.contains(id))
                    .map(|id| l.shard.file_path(id).to_string()),
            );
        }
        files.sort();
        files
    }

    pub fn find_files(&self, query: &str, limit: usize) -> Vec<FileHit> {
        let query: String = query.chars().filter(|c| !c.is_whitespace()).collect();
        let mask = crate::fuzzy::mask(&query);
        let mut hits = Vec::new();
        for l in self.snapshot() {
            for id in 0..l.shard.files().len() as u32 {
                let path = l.shard.file_path(id);
                if crate::fuzzy::mask(path) & mask != mask || l.dead.contains(&id) {
                    continue;
                }
                if let Some((score, positions)) = crate::fuzzy::matches_path(&query, path) {
                    hits.push(FileHit { path: path.to_string(), score, positions });
                }
            }
        }
        hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.path.len().cmp(&b.path.len())).then_with(|| a.path.cmp(&b.path)));
        hits.truncate(limit);
        hits
    }

    pub fn find_symbols(&self, query: &str, types_only: bool, limit: usize) -> Vec<SymbolHit> {
        let query: String = query.chars().filter(|c| !c.is_whitespace()).collect();
        // "Type.method" narrows by container.
        let (container, name) = match query.rsplit_once('.') {
            Some((container, name)) if !name.is_empty() && !container.is_empty() => (container, name),
            _ => ("", query.trim_matches('.')),
        };
        if name.is_empty() {
            return Vec::new();
        }
        let mask = crate::fuzzy::mask(name);
        let live = self.snapshot();
        let scan = |l: &Live| {
            let mut best: Vec<(i32, usize)> = Vec::new();
            for (i, symbol) in l.shard.symbols().iter().enumerate() {
                if symbol.mask & mask != mask || (types_only && !symbol.kind().is_type()) {
                    continue;
                }
                let Some((mut score, _)) = crate::fuzzy::matches(name, l.shard.symbol_name(symbol)) else { continue };
                if l.dead.contains(&symbol.file) {
                    continue;
                }
                if !container.is_empty() {
                    match crate::fuzzy::matches(container, l.shard.symbol_container(symbol)) {
                        // Enough to order by type, never enough to beat a file with that exact name.
                        Some((extra, _)) => score += extra / 20,
                        None => continue,
                    }
                }
                score += match symbol.kind() {
                    kind if kind.is_type() => 60,
                    SymbolKind::Function | SymbolKind::Method => 40,
                    SymbolKind::Field | SymbolKind::Key | SymbolKind::Variable => -60,
                    _ => 0,
                };
                let path = l.shard.file_path(symbol.file);
                if path.contains("_test.") || path.contains("/test") || path.contains("vendor/") || path.contains("third_party/") {
                    score -= 80;
                }
                best.push((score, i));
            }
            best.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            best.truncate(limit);
            best.into_iter()
                .map(|(score, i)| {
                    let symbol = &l.shard.symbols()[i];
                    let text = l.shard.symbol_name(symbol);
                    SymbolHit {
                        name: text.to_string(),
                        container: l.shard.symbol_container(symbol).to_string(),
                        kind: symbol.kind(),
                        path: l.shard.file_path(symbol.file).to_string(),
                        line: symbol.line,
                        column: symbol.column as u32,
                        end_line: symbol.end_line,
                        score,
                        positions: crate::fuzzy::matches(name, text).map(|m| m.1).unwrap_or_default(),
                    }
                })
                .collect::<Vec<_>>()
        };
        let mut hits = parallel(&live, scan);
        hits.sort_by(|a, b| {
            b.score.cmp(&a.score).then_with(|| a.name.len().cmp(&b.name.len())).then_with(|| a.path.cmp(&b.path)).then(a.line.cmp(&b.line))
        });
        hits.truncate(limit);
        hits
    }

    /// Declarations with exactly this name. The instant answer to "go to declaration" while a language
    /// server is still starting.
    pub fn declarations(&self, name: &str) -> Vec<SymbolHit> {
        let mut hits: Vec<SymbolHit> = self.find_symbols(name, false, 400).into_iter().filter(|h| h.name == name).collect();
        hits.truncate(50);
        hits
    }

    pub fn file_symbols(&self, path: &str) -> Vec<SymbolHit> {
        for l in self.snapshot() {
            if let Some(id) = l.shard.find(path).filter(|id| !l.dead.contains(id)) {
                return l
                    .shard
                    .symbols()
                    .iter()
                    .filter(|s| s.file == id)
                    .map(|s| SymbolHit {
                        name: l.shard.symbol_name(s).to_string(),
                        container: l.shard.symbol_container(s).to_string(),
                        kind: s.kind(),
                        path: path.to_string(),
                        line: s.line,
                        column: s.column as u32,
                        end_line: s.end_line,
                        score: 0,
                        positions: Vec::new(),
                    })
                    .collect();
            }
        }
        Vec::new()
    }

    /// Searches all text. `unsaved` holds the contents of modified buffers, which replace what is on disk.
    /// Returns the hits and whether the limit cut them short.
    pub fn search(
        &self,
        query: &TextQuery,
        unsaved: &HashMap<String, String>,
        limit: usize,
        cancelled: &AtomicBool,
    ) -> Result<(Vec<TextHit>, bool)> {
        if query.pattern.is_empty() {
            return Ok((Vec::new(), false));
        }
        let regex = build_regex(query)?;
        let grams = required_trigrams(query);
        let filter = file_filter(&query.file_mask)?;
        let mut paths: Vec<String> = Vec::new();
        for l in self.snapshot() {
            for id in l.shard.candidates(&grams) {
                let path = l.shard.file_path(id);
                if !l.dead.contains(&id) && !unsaved.contains_key(path) && filter(path) {
                    paths.push(path.to_string());
                }
            }
        }
        paths.extend(unsaved.keys().filter(|p| filter(p)).cloned());
        paths.sort_unstable();
        paths.dedup();
        let count = AtomicUsize::new(0);
        let search_one = |path: &String| -> Vec<TextHit> {
            if cancelled.load(Ordering::Relaxed) || count.load(Ordering::Relaxed) >= limit {
                return Vec::new();
            }
            let bytes;
            let text: &[u8] = match unsaved.get(path) {
                Some(text) => text.as_bytes(),
                None => {
                    let full = self.root.join(path);
                    if std::fs::metadata(&full).map_or(true, |m| m.len() > MAX_TEXT) {
                        return Vec::new();
                    }
                    let Ok(read) = std::fs::read(full) else { return Vec::new() };
                    bytes = read;
                    if memchr::memchr(0, &bytes[..bytes.len().min(8192)]).is_some() {
                        return Vec::new();
                    }
                    &bytes
                }
            };
            let hits = search_text(&regex, path, text, limit);
            count.fetch_add(hits.len(), Ordering::Relaxed);
            hits
        };
        let mut hits = parallel(&paths, search_one);
        hits.sort_by(|a, b| a.path.cmp(&b.path).then(a.line.cmp(&b.line)).then(a.range.start.cmp(&b.range.start)));
        let cut = hits.len() > limit;
        hits.truncate(limit);
        Ok((hits, cut))
    }
}

fn search_text(regex: &regex::bytes::Regex, path: &str, text: &[u8], limit: usize) -> Vec<TextHit> {
    let mut hits = Vec::new();
    let (mut line, mut line_start) = (0u32, 0usize);
    for found in regex.find_iter(text).take(limit) {
        if found.is_empty() {
            continue;
        }
        while let Some(newline) = memchr::memchr(b'\n', &text[line_start..found.start()]) {
            line += 1;
            line_start += newline + 1;
        }
        let line_end = memchr::memchr(b'\n', &text[found.start()..]).map_or(text.len(), |n| n + found.start());
        let end = found.end().min(line_end);
        // Long lines (minified code) keep only the part around the match.
        let from = if line_end - line_start > 400 { found.start().saturating_sub(80).max(line_start) } else { line_start };
        let to = line_end.min(from + 400).max(end);
        let before = String::from_utf8_lossy(&text[from..found.start()]).into_owned();
        let matched = String::from_utf8_lossy(&text[found.start()..end]);
        let after = String::from_utf8_lossy(&text[end..to]);
        let range = before.len()..before.len() + matched.len();
        hits.push(TextHit { path: path.to_string(), line, text: format!("{before}{matched}{}", after.trim_end_matches('\r')), range });
    }
    hits
}

pub fn build_regex(query: &TextQuery) -> Result<regex::bytes::Regex> {
    let mut pattern = if query.regex { query.pattern.clone() } else { regex::escape(&query.pattern) };
    if query.whole_word {
        pattern = format!(r"\b(?:{pattern})\b");
    }
    Ok(regex::bytes::RegexBuilder::new(&pattern).case_insensitive(!query.case_sensitive).multi_line(true).build()?)
}

/// Trigrams every match must contain.
fn required_trigrams(query: &TextQuery) -> Vec<u32> {
    let mut literals: Vec<Vec<u8>> = Vec::new();
    if query.regex {
        fn collect(hir: &regex_syntax::hir::Hir, out: &mut Vec<Vec<u8>>) {
            use regex_syntax::hir::HirKind::*;
            match hir.kind() {
                Literal(literal) => out.push(literal.0.to_vec()),
                Capture(capture) => collect(&capture.sub, out),
                Concat(parts) => parts.iter().for_each(|p| collect(p, out)),
                Repetition(repetition) if repetition.min > 0 => collect(&repetition.sub, out),
                _ => {}
            }
        }
        if let Ok(hir) = regex_syntax::parse(&query.pattern) {
            collect(&hir, &mut literals);
        }
    } else {
        literals.push(query.pattern.clone().into_bytes());
    }
    let mut grams: Vec<u32> = Vec::new();
    for literal in literals {
        // Case folding outside ASCII changes bytes, so those parts cannot narrow a search.
        for w in literal.windows(3) {
            if w.is_ascii() || query.case_sensitive {
                grams.push(trigram(w[0], w[1], w[2]));
            }
        }
    }
    grams.sort_unstable();
    grams.dedup();
    grams
}

fn file_filter(mask: &str) -> Result<impl Fn(&str) -> bool + Sync + use<>> {
    let mut builder = ignore::overrides::OverrideBuilder::new("/");
    let mut any = false;
    for glob in mask.split(',').map(str::trim).filter(|g| !g.is_empty()) {
        builder.add(glob)?;
        any = true;
    }
    let overrides = builder.build()?;
    Ok(move |path: &str| !any || !overrides.matched(Path::new("/").join(path), false).is_ignore())
}

fn parallel<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> Vec<R> + Sync) -> Vec<R> {
    let threads = if items.len() < 4 { 1 } else { std::thread::available_parallelism().map_or(4, |n| n.get()).min(6) };
    if threads == 1 {
        return items.iter().flat_map(&work).collect();
    }
    let next = AtomicUsize::new(0);
    let results = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let mut local = Vec::new();
                loop {
                    let start = next.fetch_add(8, Ordering::Relaxed);
                    if start >= items.len() {
                        break;
                    }
                    for item in &items[start..(start + 8).min(items.len())] {
                        local.extend(work(item));
                    }
                }
                results.lock().extend(local);
            });
        }
    });
    results.into_inner()
}

#[inline]
fn trigram(a: u8, b: u8, c: u8) -> u32 {
    (a.to_ascii_lowercase() as u32) << 16 | (b.to_ascii_lowercase() as u32) << 8 | c.to_ascii_lowercase() as u32
}

/// Distinct trigrams of a text, using one bit per possible trigram (2 MB, reused between files).
struct TrigramSet {
    bits: Vec<u64>,
}

impl Default for TrigramSet {
    fn default() -> Self {
        Self { bits: vec![0; 1 << 18] }
    }
}

impl TrigramSet {
    fn collect(&mut self, text: &[u8]) -> Vec<u32> {
        let mut found = Vec::with_capacity(text.len() / 4);
        for w in text.windows(3) {
            if w[2] == b'\n' || w[1] == b'\n' || w[0] == b'\n' {
                continue;
            }
            let gram = trigram(w[0], w[1], w[2]);
            let (word, bit) = (gram as usize >> 6, 1u64 << (gram & 63));
            if self.bits[word] & bit == 0 {
                self.bits[word] |= bit;
                found.push(gram);
            }
        }
        for gram in &found {
            self.bits[*gram as usize >> 6] = 0;
        }
        found
    }
}

struct Found {
    path: String,
    modified: u64,
    size: u64,
}

fn found(path: String, metadata: &std::fs::Metadata) -> Found {
    let modified = metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos() as u64);
    Found { path, modified, size: metadata.len() }
}

/// Project files in path order, honouring .gitignore.
fn walk(root: &Path) -> impl Iterator<Item = Found> {
    let base = root.to_path_buf();
    ignore::WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .filter_entry(|entry| !SKIP_DIRS.iter().any(|skip| entry.file_name() == *skip))
        .sort_by_file_name(|a, b| a.cmp(b))
        .build()
        .flatten()
        .filter(|entry| entry.file_type().is_some_and(|t| t.is_file()))
        .filter_map(move |entry| {
            let path = entry.path().strip_prefix(&base).ok()?.to_str()?.to_string();
            Some(found(path, &entry.metadata().ok()?))
        })
}

/// "3 files changed at once, mostly in api/".
fn describe(files: &[Found], when: &str) -> String {
    let mut folders: HashMap<&str, usize> = HashMap::new();
    for file in files {
        if let Some((folder, _)) = file.path.split_once('/') {
            *folders.entry(folder).or_default() += 1;
        }
    }
    let most = folders.into_iter().max_by_key(|f| f.1).filter(|f| files.len() > 20 && f.1 * 10 > files.len() * 7);
    let place = most.map(|(folder, _)| format!(", mostly in {folder}/")).unwrap_or_default();
    format!("{} file{} changed {when}{place}", files.len(), if files.len() == 1 { "" } else { "s" })
}

#[derive(Default)]
struct State {
    languages: BTreeMap<String, Stamp>,
    unfinished: Option<String>,
    shards: Vec<(String, HashSet<u32>)>,
}

/// The saved state, or why there is none that can be used.
fn read_state(dir: &Path) -> std::result::Result<State, &'static str> {
    let text = std::fs::read_to_string(dir.join("state")).map_err(|_| "First look at this project")?;
    let mut lines = text.lines();
    if lines.next() != Some(&VERSION.to_string()) {
        return Err("Phoenix changed how it stores the index");
    }
    let mut state = State::default();
    for line in lines {
        let parts: Vec<&str> = line.split('\t').collect();
        match parts[..] {
            ["language", id, hash, name, files] => {
                let files = files.split('|').map(str::to_string).collect();
                state.languages.insert(id.into(), Stamp { name: name.into(), hash: hash.parse().unwrap_or(0), files });
            }
            ["unfinished", why] => state.unfinished = Some(why.into()),
            ["shard", name, dead] => state.shards.push((name.into(), dead.split(',').filter_map(|id| id.parse().ok()).collect())),
            _ => {}
        }
    }
    Ok(state)
}

/// Indexing never takes the whole machine: half the fast cores, at most four.
pub fn worker_count() -> usize {
    #[cfg(target_os = "macos")]
    {
        let mut cores: libc::c_int = 0;
        let mut size = size_of::<libc::c_int>();
        // SAFETY: standard sysctl call with a correctly sized output.
        let ok = unsafe {
            libc::sysctlbyname(c"hw.perflevel0.physicalcpu".as_ptr(), (&raw mut cores).cast(), &mut size, std::ptr::null_mut(), 0)
        } == 0;
        if ok && cores > 0 {
            return (cores as usize / 2).clamp(2, 4);
        }
    }
    (std::thread::available_parallelism().map_or(4, |n| n.get()) / 2).clamp(1, 4)
}

/// Lets macOS schedule this thread on efficiency cores while the user is busy.
pub fn background_priority() {
    #[cfg(target_os = "macos")]
    // SAFETY: changes only the calling thread's scheduling class.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
}

/// Watches the project and reports changed paths in small batches.
pub fn watch(root: &Path, on_change: impl Fn(Vec<PathBuf>) + Send + 'static) -> Result<notify::RecommendedWatcher> {
    use notify::Watcher;
    let (sender, receiver) = std::sync::mpsc::channel::<PathBuf>();
    let base = root.to_path_buf();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let Ok(event) = event else { return };
        if matches!(event.kind, notify::EventKind::Access(_)) {
            return;
        }
        for path in event.paths {
            let relevant = path.strip_prefix(&base).is_ok_and(|p| {
                let first = p.components().next().map(|c| c.as_os_str().to_os_string());
                let in_git = first.as_deref() == Some(".git".as_ref());
                // Inside .git only the things that move a branch or stage a file matter.
                (in_git && (p.ends_with("HEAD") || p.ends_with(".git/index")))
                    || (!in_git && !p.components().any(|c| SKIP_DIRS.iter().any(|s| c.as_os_str() == *s)))
            });
            if relevant {
                let _ = sender.send(path);
            }
        }
    })?;
    watcher.watch(root, notify::RecursiveMode::Recursive)?;
    std::thread::Builder::new().name("watch".into()).spawn(move || {
        while let Ok(first) = receiver.recv() {
            let mut batch = HashSet::from([first]);
            let deadline = Instant::now() + Duration::from_millis(400);
            while let Some(left) = deadline.checked_duration_since(Instant::now()) {
                match receiver.recv_timeout(left) {
                    Ok(path) => batch.insert(path),
                    Err(_) => break,
                };
            }
            on_change(batch.into_iter().collect());
        }
    })?;
    Ok(watcher)
}

/// Hands memory that indexing used and freed back to the system, instead of keeping it for later.
pub fn release_memory() {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn malloc_zone_pressure_relief(zone: *mut libc::c_void, goal: usize) -> usize;
        }
        // SAFETY: a null zone means all zones, and a goal of zero means as much as possible.
        unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: only trims free memory.
    unsafe {
        libc::malloc_trim(0);
    }
}

/// Whether a path is ignored by the project's top-level rules.
pub struct Ignored(ignore::gitignore::Gitignore);

impl Ignored {
    pub fn new(root: &Path) -> Self {
        let mut builder = ignore::gitignore::GitignoreBuilder::new(root);
        builder.add(root.join(".gitignore"));
        builder.add(root.join(".git/info/exclude"));
        Self(builder.build().unwrap_or_else(|_| ignore::gitignore::Gitignore::empty()))
    }

    pub fn matches(&self, path: &Path, is_dir: bool) -> bool {
        path.strip_prefix(self.0.path()).is_ok() && self.0.matched_path_or_any_parents(path, is_dir).is_ignore()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(name: &str, files: &[(&str, &str)]) -> (PathBuf, Arc<Index>) {
        let root = std::env::temp_dir().join(format!("phoenix-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let index = Index::open(&root, Registry::open());
        index.refresh("since last time").unwrap();
        (root, index)
    }

    fn find(index: &Index, pattern: &str, regex: bool, unsaved: &HashMap<String, String>) -> Vec<(String, u32)> {
        let query = TextQuery { pattern: pattern.into(), regex, ..Default::default() };
        index.search(&query, unsaved, 100, &AtomicBool::new(false)).unwrap().0.into_iter().map(|h| (h.path, h.line)).collect()
    }

    /// A language without a grammar: it lists no symbols, but the index treats it like any other.
    fn language(packs: &Path, id: &str, queries: &str) {
        let dir = packs.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("pack.toml"), format!("id = \"{id}\"\nname = \"{}\"\ngrammar = \"{id}\"\nextensions = [\"{id}\"]\n", id.to_uppercase())).unwrap();
        std::fs::write(dir.join("symbols.scm"), queries).unwrap();
    }

    #[test]
    fn a_language_change_reads_only_its_own_files() {
        let (root, index) = project("languages", &[("a.aa", "one"), ("b.aa", "two"), ("c.bb", "three"), ("d.txt", "four"), ("e.txt", "five"), ("f.txt", "six")]);
        drop(index);
        let _ = std::fs::remove_dir_all(crate::paths::project_cache(&root.canonicalize().unwrap()));
        let folder = root.join(".git/packs");
        let packs = Registry::at(folder.clone());
        let index = Index::open(&root, packs.clone());
        let run = |index: &Index| (index.refresh("since last time").unwrap().indexed, index.history().first().map(|r| r.why.clone()).unwrap_or_default());
        assert_eq!(run(&index), (6, "First look at this project".into()));
        for (change, expected) in [(Some(("aa", "x")), (2, "AA was added")), (Some(("bb", "x")), (1, "BB was added")), (Some(("aa", "y")), (2, "AA was updated")), (None, (1, "BB was removed"))] {
            match change {
                Some((id, queries)) => language(&folder, id, queries),
                None => std::fs::remove_dir_all(folder.join("bb")).unwrap(),
            }
            packs.reload();
            assert_eq!(run(&index), (expected.0, expected.1.to_string()));
            assert_eq!(index.refresh("again").unwrap().indexed, 0);
        }
        // The same holds for a change made while the project was closed.
        drop(index);
        language(&folder, "aa", "z");
        std::fs::write(root.join("d.txt"), "changed").unwrap();
        packs.reload();
        let index = Index::open(&root, packs);
        assert_eq!(run(&index), (3, "AA was updated, and 1 other file changed since last time".into()));
        assert_eq!(find(&index, "two", false, &HashMap::new()), [("b.aa".into(), 0)]);
        assert_eq!(index.stats().files, 6);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_paused_run_keeps_its_work_and_its_reason() {
        let texts: Vec<(String, String)> = (0..40).map(|i| (format!("f{i:02}.txt"), format!("word{i:02}"))).collect();
        let files: Vec<(&str, &str)> = texts.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let (root, index) = project("pause", &files);
        index.forget();
        index.pause();
        assert_eq!(index.refresh("at once").unwrap().indexed, 0);
        assert!(index.activity().unwrap().paused);
        // A file saved meanwhile is still followed.
        assert_eq!(index.update(&[root.join("f03.txt")]).unwrap(), 1);
        assert_eq!(find(&index, "word03", false, &HashMap::new()), [("f03.txt".into(), 0)]);
        // A restart remembers what was left to do and why.
        drop(index);
        let index = Index::open(&root, Registry::open());
        assert_eq!(index.refresh("since last time").unwrap().indexed, 39);
        assert_eq!(index.history()[0].why, "You asked for a new index");
        assert!(index.activity().is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn tidying_copies_entries_without_reading_files() {
        let (root, index) = project("tidy", &[("a.txt", "alpha"), ("b.txt", "beta"), ("c.txt", "gamma"), ("d.txt", "delta")]);
        let old = index.snapshot()[0].shard.path.clone();
        // Changed behind the watcher's back: a copy must still say what was indexed.
        std::fs::remove_file(root.join("a.txt")).unwrap();
        std::fs::remove_file(root.join("b.txt")).unwrap();
        let before = index.snapshot()[0].shard.entries(&HashSet::from([0, 1]));
        index.update(&[root.join("a.txt"), root.join("b.txt")]).unwrap();
        let live = index.snapshot();
        assert_ne!(live[0].shard.path, old);
        let after = live[0].shard.entries(&HashSet::new());
        assert_eq!(before.iter().map(|e| (&e.path, &e.trigrams)).collect::<Vec<_>>(), after.iter().map(|e| (&e.path, &e.trigrams)).collect::<Vec<_>>());
        assert_eq!(find(&index, "gamma", false, &HashMap::new()), [("c.txt".into(), 0)]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn follows_changes_and_unsaved_text() {
        let (root, index) = project("changes", &[("a.txt", "alpha beta\ngamma"), ("sub/b.txt", "delta"), (".gitignore", "skip\n"), ("skip/c.txt", "alpha")]);
        let none = HashMap::new();
        assert_eq!(find(&index, "GAMMA", false, &none), [("a.txt".into(), 1)]);
        assert_eq!(find(&index, "al.ha", true, &none), [("a.txt".into(), 0)]);
        assert_eq!(index.find_files("b.txt", 5)[0].path, "sub/b.txt");
        // Edited, created and deleted files.
        std::fs::write(root.join("a.txt"), "epsilon!").unwrap();
        std::fs::write(root.join("new.txt"), "alpha again").unwrap();
        std::fs::remove_file(root.join("sub/b.txt")).unwrap();
        index.update(&[root.join("a.txt"), root.join("new.txt"), root.join("sub/b.txt")]).unwrap();
        assert_eq!(find(&index, "alpha", false, &none), [("new.txt".into(), 0)]);
        assert!(find(&index, "delta", false, &none).is_empty());
        // What is on screen wins over what is on disk.
        let unsaved = HashMap::from([("a.txt".to_string(), "one\ndelta".to_string())]);
        assert_eq!(find(&index, "delta", false, &unsaved), [("a.txt".into(), 1)]);
        assert!(find(&index, "epsilon", false, &unsaved).is_empty());
        // A second start reads the same index from disk.
        drop(index);
        let again = Index::open(&root, Registry::open());
        assert_eq!(find(&again, "alpha", false, &none), [("new.txt".into(), 0)]);
        assert_eq!(again.refresh("since last time").unwrap().indexed, 0);
        let _ = std::fs::remove_dir_all(root);
    }
}
