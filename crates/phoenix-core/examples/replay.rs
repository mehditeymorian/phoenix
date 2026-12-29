//! How good the answers to conflicts are, measured on merges that people made:
//!
//!     PHOENIX_CATALOG=PACKS cargo run --release -p phoenix-core --example replay -- REPOSITORY [HOW_MANY] [--show]
//!
//! Every merge commit is merged again without touching files. Each answer is compared with what was committed.
use phoenix_core::{merge, pack, resolve};
use std::collections::BTreeMap;
use std::process::Command;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (repo, most) = (&args[0], args.get(1).map_or("400", |n| n));
    let show = args.iter().any(|a| a == "--show");
    let git = |list: &[&str]| Command::new("git").arg("-C").arg(repo).args(list).output().unwrap();
    let packs = pack::Registry::everything();
    let text = |name: &str| String::from_utf8(git(&["cat-file", "blob", name]).stdout).ok().map(|t| t.replace("\r\n", "\n"));
    let merges = String::from_utf8(git(&["log", "--merges", "--format=%H %P", "-n", most]).stdout).unwrap();
    let (mut conflicts, mut files, mut clean) = (0, 0, 0);
    // By reason: as committed, with other spacing or order, and different.
    let mut table: BTreeMap<(bool, String), [usize; 3]> = BTreeMap::new();
    for line in merges.lines() {
        let words: Vec<&str> = line.split(' ').collect();
        let [commit, ours, theirs] = words[..] else { continue };
        let out = git(&["merge-tree", "--write-tree", "--no-messages", "-z", ours, theirs]);
        if out.status.code() != Some(1) {
            continue;
        }
        let mut sides: BTreeMap<String, [Option<String>; 3]> = BTreeMap::new();
        for entry in String::from_utf8_lossy(&out.stdout).split('\0').skip(1) {
            let Some((about, path)) = entry.split_once('\t') else { continue };
            let about: Vec<&str> = about.split(' ').collect();
            sides.entry(path.into()).or_default()[about[2].parse::<usize>().unwrap() - 1] = Some(about[1].into());
        }
        for (path, blobs) in sides {
            let [base, Some(o), Some(t)] = &blobs else { continue };
            let (Some(o), Some(t), Some(done)) = (text(o), text(t), text(&format!("{commit}:{path}"))) else { continue };
            let base = base.as_ref().and_then(|b| text(b)).unwrap_or_default();
            let found = resolve::answers(Some(&packs), path.as_ref(), &base, &o, &t);
            let chunks: Vec<_> = merge::chunks(&base, &o, &t).into_iter().filter(|c| c.side == merge::Side::Conflict).collect();
            files += 1;
            conflicts += found.len();
            clean += found.iter().all(|a| a.as_ref().is_some_and(|a| a.sure)) as usize;
            for (answer, chunk) in found.iter().zip(&chunks) {
                let Some(a) = answer else { continue };
                let words = |t: &str| { let mut w: Vec<String> = t.split(|c: char| c.is_whitespace() || c == ',').filter(|w| !w.is_empty()).map(str::to_string).collect(); w.sort(); w };
                let lines = |t: &str| t.lines().map(|l| l.trim().trim_end_matches(',').to_string()).filter(|l| !l.is_empty()).collect::<Vec<_>>();
                let place = if done.contains(&a.text) { 0 } else if lines(&a.text).iter().all(|l| done.lines().any(|d| d.trim().trim_end_matches(',') == l)) || done.contains(a.text.trim()) || words(&done) == words(&a.text) { 1 } else { 2 };
                let reason = a.why.split(',').next().unwrap().split("this takes").next().unwrap();
                let reason = if reason.starts_with("You added") { "independent declarations" } else if reason.starts_with("Both raised") { "higher version" } else { reason };
                table.entry((!a.sure, reason.to_string())).or_default()[place] += 1;
                if show && place == 2 {
                    let part = |t: &str, r: &std::ops::Range<u32>| merge::lines(t)[r.start as usize..r.end as usize].concat();
                    println!("==== {} {path}  {}{}\n---- base\n{}---- ours\n{}---- theirs\n{}---- answer\n{}", &commit[..9], if a.sure { "SURE " } else { "" }, a.why, part(&base, &chunk.base), part(&o, &chunk.ours), part(&t, &chunk.theirs), a.text);
                }
            }
        }
    }
    println!("\n{files} files with {conflicts} conflicts; {clean} files settle by themselves");
    println!("{:>9} {:>9} {:>9}  reason", "same", "moved", "other");
    for ((likely, reason), [same, moved, other]) in table {
        println!("{same:>9} {moved:>9} {other:>9}  {}{reason}", if likely { "likely: " } else { "sure:   " });
    }
}
