//! Exercises the engine from a terminal: `engine packs`, `engine index DIR`, `engine sym DIR NAME`,
//! `engine text DIR PATTERN`, `engine show FILE`.
use phoenix_core::{index::{Index, TextQuery}, pack::{self, Registry}, syntax, usage};
use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

/// Says on the terminal why a pack does not load.
struct Say;
impl log::Log for Say {
    fn enabled(&self, about: &log::Metadata) -> bool {
        about.level() <= log::Level::Warn
    }
    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            eprintln!("{}", record.args());
        }
    }
    fn flush(&self) {}
}

fn main() {
    let _ = log::set_logger(&Say).map(|_| log::set_max_level(log::LevelFilter::Warn));
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or_default();
    let registry = Registry::open();
    match arg(0) {
        "packs" => {
            let mut bad = 0;
            for (manifest, _) in pack::catalog() {
                registry.install(&manifest.id).expect("install");
                let ok = registry.load(&manifest.id).is_some();
                bad += !ok as i32;
                println!("{} {}", if ok { "ok " } else { "BAD" }, manifest.id);
            }
            // Every language has to load, or it is one in name only.
            std::process::exit(bad.min(1));
        }
        "index" => {
            let index = Index::open(Path::new(arg(1)), registry);
            let update = index.refresh("since last time").unwrap();
            println!("{update:?}\n{:?}", index.stats());
            println!("memory {}", usage::format(usage::own_memory()));
        }
        "sym" => {
            let index = Index::open(Path::new(arg(1)), registry);
            let start = Instant::now();
            let hits = index.find_symbols(arg(2), false, 12);
            println!("{:?}", start.elapsed());
            for h in hits {
                println!("{:5} {} {}.{}  {}:{}", h.score, h.kind.label(), h.container, h.name, h.path, h.line + 1);
            }
            let start = Instant::now();
            let files = index.find_files(arg(2), 5);
            println!("{:?} {:?}", start.elapsed(), files.iter().map(|f| &f.path).collect::<Vec<_>>());
            println!("memory {}", usage::format(usage::own_memory()));
        }
        "text" => {
            let index = Index::open(Path::new(arg(1)), registry);
            let query = TextQuery { pattern: arg(2).into(), regex: args.len() > 3, case_sensitive: true, ..Default::default() };
            let start = Instant::now();
            let (hits, more) = index.search(&query, &HashMap::new(), 100_000, &Default::default()).unwrap();
            println!("{} hits {more} in {:?}", hits.len(), start.elapsed());
            for h in hits.iter().take(4) {
                println!("{}:{} {}", h.path, h.line + 1, h.text.trim());
            }
        }
        "show" => {
            let path = Path::new(arg(1));
            let text = std::fs::read_to_string(path).unwrap();
            let pack = registry.load_for_path(path).expect("no pack");
            let start = Instant::now();
            let tree = syntax::parse(&pack, &text, None).unwrap();
            let parsed = start.elapsed();
            let spans = syntax::highlight(&pack, &tree, &text, 0..text.len());
            println!("parse {parsed:?} highlight {:?}", start.elapsed() - parsed);
            for (range, style) in spans.iter().take(40) {
                println!("{style:?} {:?}", &text[range.clone()]);
            }
            for s in syntax::symbols(&pack, &tree, &text) {
                println!("{}{} {} [{}] {}-{}", "  ".repeat(s.depth as usize), s.kind.label(), s.name, s.container, s.line + 1, s.end_line + 1);
            }
            println!("{:?}", syntax::runnables(&pack, &tree, &text));
        }
        _ => eprintln!("packs | index DIR | sym DIR NAME | text DIR PATTERN [regex] | show FILE"),
    }
}
