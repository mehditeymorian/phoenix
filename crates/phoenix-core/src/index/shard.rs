//! An immutable slice of the index: a few hundred files, their symbols and their trigrams, in one flat
//! file that is memory-mapped. Nothing is deserialised, so an idle index costs address space, not RAM.
//!
//! Layout: header, then file records (sorted by path), symbol records, trigram records, and three blobs
//! (paths, names, posting lists). Records are plain little-endian structs, 8-byte aligned.
use crate::syntax::{Symbol, SymbolKind};
use anyhow::{Context, Result, bail};
use memmap2::Mmap;
use std::path::{Path, PathBuf};

const MAGIC: u64 = 0x3130_4452_4853_474b; // "KGSHRD01"

#[cfg(target_endian = "big")]
compile_error!("the index format is little-endian");

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Header {
    magic: u64,
    files: u32,
    symbols: u32,
    trigrams: u32,
    paths: u32,
    names: u32,
    postings: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FileRecord {
    pub modified: u64,
    pub size: u32,
    path: u32,
    path_len: u32,
    _reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SymbolRecord {
    pub mask: u32,
    name: u32,
    container: u32,
    pub file: u32,
    pub line: u32,
    pub end_line: u32,
    pub column: u16,
    name_len: u8,
    container_len: u8,
    kind: u8,
    pub depth: u8,
    _reserved: u16,
}

impl SymbolRecord {
    pub fn kind(&self) -> SymbolKind {
        SymbolKind::from_u8(self.kind)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct TrigramRecord {
    trigram: u32,
    offset: u32,
    count: u32,
    _reserved: u32,
}

pub struct Shard {
    map: Mmap,
    header: Header,
    pub path: PathBuf,
}

/// What the builder needs to know about one file.
pub struct Entry {
    pub path: String,
    pub modified: u64,
    pub size: u32,
    pub symbols: Vec<Symbol>,
    /// Distinct trigrams of the lowercased text. Empty for binary and very large files.
    pub trigrams: Vec<u32>,
}

fn bytes_of<T: Copy>(items: &[T]) -> &[u8] {
    // SAFETY: only used with the padding-free repr(C) records above.
    unsafe { std::slice::from_raw_parts(items.as_ptr().cast(), std::mem::size_of_val(items)) }
}

pub fn write(path: &Path, mut entries: Vec<Entry>) -> Result<()> {
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    let (mut files, mut symbols) = (Vec::with_capacity(entries.len()), Vec::new());
    let (mut paths, mut names) = (String::new(), String::new());
    let mut interned = std::collections::HashMap::<String, u32>::new();
    let mut intern = |text: &str, names: &mut String| -> (u32, u8) {
        let mut end = text.len().min(255);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let text = &text[..end];
        let offset = *interned.entry(text.to_string()).or_insert_with(|| {
            names.push_str(text);
            (names.len() - text.len()) as u32
        });
        (offset, end as u8)
    };
    let mut pairs: Vec<u64> = Vec::with_capacity(entries.iter().map(|e| e.trigrams.len()).sum());
    for (id, entry) in entries.iter().enumerate() {
        files.push(FileRecord {
            modified: entry.modified,
            size: entry.size,
            path: paths.len() as u32,
            path_len: entry.path.len() as u32,
            _reserved: 0,
        });
        paths.push_str(&entry.path);
        for symbol in &entry.symbols {
            let (name, name_len) = intern(&symbol.name, &mut names);
            let (container, container_len) = intern(&symbol.container, &mut names);
            symbols.push(SymbolRecord {
                mask: crate::fuzzy::mask(&symbol.name),
                name,
                container,
                file: id as u32,
                line: symbol.line,
                end_line: symbol.end_line,
                column: symbol.column.min(u16::MAX as u32) as u16,
                name_len,
                container_len,
                kind: symbol.kind as u8,
                depth: symbol.depth,
                _reserved: 0,
            });
        }
        pairs.extend(entry.trigrams.iter().map(|t| (*t as u64) << 32 | id as u64));
    }
    drop(entries);
    pairs.sort_unstable();
    let mut trigrams: Vec<TrigramRecord> = Vec::new();
    let mut postings: Vec<u8> = Vec::with_capacity(pairs.len());
    let mut previous = 0u32;
    for pair in &pairs {
        let (trigram, file) = ((pair >> 32) as u32, *pair as u32);
        if trigrams.last().is_none_or(|t| t.trigram != trigram) {
            trigrams.push(TrigramRecord { trigram, offset: postings.len() as u32, count: 0, _reserved: 0 });
            previous = 0;
        }
        let mut delta = file - previous;
        previous = file;
        while delta >= 0x80 {
            postings.push(delta as u8 | 0x80);
            delta >>= 7;
        }
        postings.push(delta as u8);
        trigrams.last_mut().unwrap().count += 1;
    }
    let header = Header {
        magic: MAGIC,
        files: files.len() as u32,
        symbols: symbols.len() as u32,
        trigrams: trigrams.len() as u32,
        paths: paths.len() as u32,
        names: names.len() as u32,
        postings: postings.len() as u32,
    };
    let temporary = path.with_extension("tmp");
    {
        use std::io::Write;
        let mut out = std::io::BufWriter::new(std::fs::File::create(&temporary)?);
        out.write_all(bytes_of(&[header]))?;
        out.write_all(bytes_of(&files))?;
        out.write_all(bytes_of(&symbols))?;
        out.write_all(bytes_of(&trigrams))?;
        out.write_all(paths.as_bytes())?;
        out.write_all(names.as_bytes())?;
        out.write_all(&postings)?;
        out.flush()?;
    }
    std::fs::rename(temporary, path)?;
    Ok(())
}

impl Shard {
    pub fn open(path: &Path) -> Result<Self> {
        let file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
        // SAFETY: shards are written once under a temporary name, renamed into place and never modified.
        let map = unsafe { Mmap::map(&file)? };
        if map.len() < size_of::<Header>() {
            bail!("truncated shard");
        }
        // SAFETY: the map is page-aligned and long enough; Header is plain integers.
        let header = unsafe { *map.as_ptr().cast::<Header>() };
        let shard = Self { map, header, path: path.to_path_buf() };
        if header.magic != MAGIC || shard.postings_at() + header.postings as usize != shard.map.len() {
            bail!("damaged shard");
        }
        std::str::from_utf8(shard.blob(shard.paths_at(), header.paths)).context("damaged paths")?;
        std::str::from_utf8(shard.blob(shard.names_at(), header.names)).context("damaged names")?;
        #[cfg(unix)]
        let _ = shard.map.advise(memmap2::Advice::Random);
        Ok(shard)
    }

    fn files_at(&self) -> usize {
        size_of::<Header>()
    }
    fn symbols_at(&self) -> usize {
        self.files_at() + self.header.files as usize * size_of::<FileRecord>()
    }
    fn trigrams_at(&self) -> usize {
        self.symbols_at() + self.header.symbols as usize * size_of::<SymbolRecord>()
    }
    fn paths_at(&self) -> usize {
        self.trigrams_at() + self.header.trigrams as usize * size_of::<TrigramRecord>()
    }
    fn names_at(&self) -> usize {
        self.paths_at() + self.header.paths as usize
    }
    fn postings_at(&self) -> usize {
        self.names_at() + self.header.names as usize
    }

    fn blob(&self, at: usize, len: u32) -> &[u8] {
        &self.map[at..at + len as usize]
    }

    fn records<T: Copy>(&self, at: usize, count: u32) -> &[T] {
        let bytes = &self.map[at..at + count as usize * size_of::<T>()];
        debug_assert_eq!(bytes.as_ptr().align_offset(align_of::<T>()), 0);
        // SAFETY: bounds were checked by the slice above; every section before the blobs is a multiple
        // of 8 bytes long, so the pointer is aligned; T is plain integers.
        unsafe { std::slice::from_raw_parts(bytes.as_ptr().cast(), count as usize) }
    }

    pub fn files(&self) -> &[FileRecord] {
        self.records(self.files_at(), self.header.files)
    }

    pub fn symbols(&self) -> &[SymbolRecord] {
        self.records(self.symbols_at(), self.header.symbols)
    }

    fn trigrams(&self) -> &[TrigramRecord] {
        self.records(self.trigrams_at(), self.header.trigrams)
    }

    fn text(&self, base: usize, offset: u32, len: usize) -> &str {
        let start = base + offset as usize;
        self.map.get(start..start + len).and_then(|b| std::str::from_utf8(b).ok()).unwrap_or_default()
    }

    pub fn file_path(&self, file: u32) -> &str {
        let record = &self.files()[file as usize];
        self.text(self.paths_at(), record.path, record.path_len as usize)
    }

    pub fn symbol_name(&self, symbol: &SymbolRecord) -> &str {
        self.text(self.names_at(), symbol.name, symbol.name_len as usize)
    }

    pub fn symbol_container(&self, symbol: &SymbolRecord) -> &str {
        self.text(self.names_at(), symbol.container, symbol.container_len as usize)
    }

    pub fn find(&self, path: &str) -> Option<u32> {
        let files = self.files();
        let at = files.partition_point(|f| self.text(self.paths_at(), f.path, f.path_len as usize) < path);
        (at < files.len() && self.file_path(at as u32) == path).then_some(at as u32)
    }

    pub fn bytes(&self) -> usize {
        self.map.len()
    }

    /// Everything known about the files that are not in `dead`, to write it again elsewhere without reading them.
    pub fn entries(&self, dead: &std::collections::HashSet<u32>) -> Vec<Entry> {
        let mut place = vec![usize::MAX; self.files().len()];
        let mut out: Vec<Entry> = Vec::with_capacity(place.len() - dead.len().min(place.len()));
        for (id, file) in self.files().iter().enumerate() {
            if !dead.contains(&(id as u32)) {
                place[id] = out.len();
                out.push(Entry { path: self.file_path(id as u32).to_string(), modified: file.modified, size: file.size, symbols: Vec::new(), trigrams: Vec::new() });
            }
        }
        for s in self.symbols() {
            if let Some(entry) = out.get_mut(place[s.file as usize]) {
                entry.symbols.push(Symbol {
                    name: self.symbol_name(s).to_string(),
                    kind: s.kind(),
                    container: self.symbol_container(s).to_string(),
                    line: s.line,
                    column: s.column as u32,
                    end_line: s.end_line,
                    depth: s.depth,
                });
            }
        }
        for t in self.trigrams() {
            let Some(bytes) = self.map.get(self.postings_at() + t.offset as usize..) else { continue };
            for id in (Decode { bytes, remaining: t.count, value: 0 }) {
                if let Some(entry) = place.get(id as usize).and_then(|p| out.get_mut(*p)) {
                    entry.trigrams.push(t.trigram);
                }
            }
        }
        out
    }

    fn posting(&self, trigram: u32) -> Option<(u32, &[u8])> {
        let table = self.trigrams();
        let record = &table[table.binary_search_by_key(&trigram, |t| t.trigram).ok()?];
        Some((record.count, self.map.get(self.postings_at() + record.offset as usize..)?))
    }

    /// Files whose text contains every one of `trigrams`. An empty list means "cannot narrow down".
    pub fn candidates(&self, trigrams: &[u32]) -> Vec<u32> {
        let mut lists = Vec::with_capacity(trigrams.len());
        for trigram in trigrams {
            match self.posting(*trigram) {
                Some(list) => lists.push(list),
                None => return Vec::new(),
            }
        }
        lists.sort_by_key(|(count, _)| *count);
        let mut result: Option<Vec<u32>> = None;
        for (count, bytes) in lists {
            let mut ids = Decode { bytes, remaining: count, value: 0 };
            result = Some(match result {
                None => ids.collect(),
                Some(current) => {
                    let mut next = ids.next();
                    let mut kept = Vec::with_capacity(current.len());
                    for id in current {
                        while next.is_some_and(|n| n < id) {
                            next = ids.next();
                        }
                        if next == Some(id) {
                            kept.push(id);
                        }
                    }
                    kept
                }
            });
            if result.as_ref().is_some_and(|r| r.len() < 3) {
                break;
            }
        }
        result.unwrap_or_else(|| (0..self.header.files).collect())
    }
}

struct Decode<'a> {
    bytes: &'a [u8],
    remaining: u32,
    value: u32,
}

impl Iterator for Decode<'_> {
    type Item = u32;
    fn next(&mut self) -> Option<u32> {
        if self.remaining == 0 {
            return None;
        }
        self.remaining -= 1;
        let (mut delta, mut shift) = (0u32, 0);
        loop {
            let (&byte, rest) = self.bytes.split_first()?;
            self.bytes = rest;
            delta |= ((byte & 0x7f) as u32) << shift;
            if byte & 0x80 == 0 || shift > 28 {
                break;
            }
            shift += 7;
        }
        self.value += delta;
        Some(self.value)
    }
}
