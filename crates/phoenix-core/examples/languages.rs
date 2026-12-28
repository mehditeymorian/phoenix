//! How long the index takes when languages change: `cargo run --release --example languages -- PROJECT PACKS LANGUAGE…`
//! Starts from nothing, then adds, and at the end removes, each language given.
use phoenix_core::index::Index;
use phoenix_core::pack::Registry;
use std::path::{Path, PathBuf};
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [root, catalog, languages @ ..] = &args[..] else { panic!("PROJECT PACKS LANGUAGE…") };
    let scratch = std::env::temp_dir().join(format!("phoenix-languages-{}", std::process::id()));
    // SAFETY: no other thread is running yet.
    unsafe { std::env::set_var("PHOENIX_CACHE", scratch.join("cache")) };
    let packs = Registry::at(scratch.join("packs"));
    let index = Index::open(Path::new(root), packs.clone());
    let run = |what: &str| {
        let started = Instant::now();
        let update = index.refresh("at once").unwrap();
        let why = index.history().first().map(|r| r.why.clone()).unwrap_or_default();
        println!("{what:22} {:6} files read  {:6.2} s  {:7} symbols  {:3} MB   {why}", update.indexed, started.elapsed().as_secs_f32(), index.stats().symbols, index.stats().disk_bytes >> 20);
    };
    run("no languages");
    for id in languages {
        packs.install_from(&PathBuf::from(catalog).join(id)).unwrap();
        run(&format!("+ {id}"));
    }
    run("nothing changed");
    for id in languages {
        packs.uninstall(id).unwrap();
        run(&format!("- {id}"));
    }
    let _ = std::fs::remove_dir_all(scratch);
}
