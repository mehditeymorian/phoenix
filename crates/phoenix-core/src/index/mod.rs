//! The project index: every file name, every declaration, and a trigram index of all text.
//!
//! It is built once, kept on disk as immutable shards, and only ever told about files that changed. On
//! open, files are compared by size and modification time; a project that did not change does no work.
pub mod shard;

use crate::pack::Registry;
use crate::syntax::{self, SymbolKind};
use anyhow::Result;
use parking_lot::{Mutex, RwLock};
use shard::{Entry, Shard};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const VERSION: u32 = 1;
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
    pub pending: AtomicUsize,
    pub total: AtomicUsize,
    pub busy: AtomicBool,
    stop: AtomicBool,
}

impl Index {
    /// Opens the stored index. Queries work at once against whatever is on disk; call `refresh` on a
    /// background thread to catch up.
    pub fn open(root: &Path, packs: Arc<Registry>) -> Arc<Self> {
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let dir = crate::paths::project_cache(&root).join("index");
        let _ = std::fs::create_dir_all(&dir);
        let mut live = Vec::new();
        let mut next = 0;
        if let Some(state) = read_state(&dir, packs.fingerprint()) {
            for (name, dead) in state {
                if let Ok(shard) = Shard::open(&dir.join(&name)) {
                    next = next.max(name.trim_end_matches(".shard").parse::<u64>().unwrap_or(0) + 1);
                    live.push(Live { shard: Arc::new(shard), dead: Arc::new(dead) });
                }
            }
        } else {
            for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let _ = std::fs::remove_file(entry.path());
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
        })
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Asks running work to finish early. Used when the project closes.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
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

    /// Compares the whole project with the index and indexes only what differs.
    pub fn refresh(&self) -> Result<Update> {
        let mut writer = self.writer.lock();
        self.busy.store(true, Ordering::Release);
        let result = self.refresh_locked(&mut writer);
        self.busy.store(false, Ordering::Release);
        self.pending.store(0, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
        result
    }

    fn refresh_locked(&self, next: &mut u64) -> Result<Update> {
        let started = Instant::now();
        let live = self.snapshot();
        let mut seen: Vec<HashSet<u32>> = live.iter().map(|_| HashSet::new()).collect();
        let mut stale = Vec::new();
        let mut scanned = 0;
        for file in walk(&self.root) {
            if self.stop.load(Ordering::Acquire) {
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
        if indexed > 0 {
            self.build(stale, next)?;
        }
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
            self.build(files, &mut writer)?;
        }
        if changed > 0 {
            self.tidy(&mut writer)?;
            self.save()?;
            self.generation.fetch_add(1, Ordering::AcqRel);
        }
        Ok(changed)
    }

    fn build(&self, files: Vec<Found>, next: &mut u64) -> Result<()> {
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
        self.total.store(total, Ordering::Release);
        self.pending.store(total, Ordering::Release);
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
                        if self.stop.load(Ordering::Acquire) {
                            break;
                        }
                        let mut entries = Vec::with_capacity(chunk.len());
                        for file in chunk {
                            entries.push(self.read_entry(file, &mut grams));
                            self.pending.fetch_sub(1, Ordering::AcqRel);
                        }
                        let path = self.dir.join(format!("{}.shard", first + number as u64));
                        match shard::write(&path, entries).and_then(|_| Shard::open(&path)) {
                            // Published one by one, so search improves while indexing runs.
                            Ok(shard) => {
                                self.live.write().push(Live { shard: Arc::new(shard), dead: Default::default() });
                                self.generation.fetch_add(1, Ordering::AcqRel);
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
        let mut files = Vec::new();
        for l in &retire {
            for id in (0..l.shard.files().len() as u32).filter(|id| !l.dead.contains(id)) {
                let path = l.shard.file_path(id).to_string();
                if let Ok(metadata) = std::fs::metadata(self.root.join(&path)) {
                    files.push(found(path, &metadata));
                }
            }
        }
        let names: HashSet<PathBuf> = retire.iter().map(|l| l.shard.path.clone()).collect();
        if !files.is_empty() {
            files.sort_by(|a, b| a.path.cmp(&b.path));
            self.build(files, next)?;
        }
        self.live.write().retain(|l| !names.contains(&l.shard.path));
        for name in names {
            let _ = std::fs::remove_file(name);
        }
        Ok(())
    }

    fn save(&self) -> Result<()> {
        let mut out = format!("{VERSION} {}\n", self.packs.fingerprint());
        for l in self.snapshot() {
            let name = l.shard.path.file_name().unwrap_or_default().to_string_lossy().to_string();
            let mut dead: Vec<u32> = l.dead.iter().copied().collect();
            dead.sort_unstable();
            let dead: Vec<String> = dead.iter().map(u32::to_string).collect();
            out.push_str(&format!("{name} {}\n", dead.join(",")));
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

fn read_state(dir: &Path, fingerprint: u64) -> Option<Vec<(String, HashSet<u32>)>> {
    let text = std::fs::read_to_string(dir.join("state")).ok()?;
    let mut lines = text.lines();
    if lines.next()? != format!("{VERSION} {fingerprint}") {
        return None;
    }
    Some(
        lines
            .filter_map(|line| {
                let (name, dead) = line.split_once(' ')?;
                Some((name.to_string(), dead.split(',').filter_map(|id| id.parse().ok()).collect()))
            })
            .collect(),
    )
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
        index.refresh().unwrap();
        (root, index)
    }

    fn find(index: &Index, pattern: &str, regex: bool, unsaved: &HashMap<String, String>) -> Vec<(String, u32)> {
        let query = TextQuery { pattern: pattern.into(), regex, ..Default::default() };
        index.search(&query, unsaved, 100, &AtomicBool::new(false)).unwrap().0.into_iter().map(|h| (h.path, h.line)).collect()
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
        assert_eq!(again.refresh().unwrap().indexed, 0);
        let _ = std::fs::remove_dir_all(root);
    }
}
