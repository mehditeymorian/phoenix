//! How far a piece of background work is: told by whoever does it, read by the window.
use std::io::Read;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

/// What can be said about the work right now.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Told {
    /// What is being done, such as "Pulling".
    pub title: String,
    /// The part under way, such as "Receiving objects".
    pub detail: String,
    /// From 0 to 1, or None while nobody can say.
    pub share: Option<f32>,
}

/// Held by the work for as long as it runs, which is how the window knows that it goes on.
#[derive(Clone, Default)]
pub struct Progress {
    told: Arc<Mutex<Told>>,
    /// The title was given, so the commands that run do not replace it.
    named: bool,
}

impl Progress {
    /// Without a title, the git commands that run give it one.
    pub fn new(title: &str) -> Self {
        Self { told: Arc::new(Mutex::new(Told { title: title.into(), ..Default::default() })), named: !title.is_empty() }
    }

    pub fn told(&self) -> Told {
        self.told.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Nobody but the one who asks holds it any more.
    pub fn is_over(&self) -> bool {
        Arc::strong_count(&self.told) == 1
    }

    pub fn say(&self, detail: &str, share: Option<f32>) {
        let mut told = self.told.lock().unwrap_or_else(|e| e.into_inner());
        told.share = share;
        if told.detail != detail {
            told.detail = detail.into();
        }
    }

    /// A git command starts, and nothing is known about its end yet.
    pub(crate) fn starts(&self, args: &[&str]) {
        let Some(title) = title(args) else { return };
        let mut told = self.told.lock().unwrap_or_else(|e| e.into_inner());
        (told.detail, told.share) = (String::new(), None);
        if !self.named {
            told.title = title.into();
        }
    }
}

/// What a git command does, for those that can take a while.
fn title(args: &[&str]) -> Option<&'static str> {
    Some(match args.first().copied()? {
        "fetch" => "Fetching",
        "pull" => "Pulling",
        "push" => "Pushing",
        "clone" => "Cloning",
        "merge" => "Merging",
        "rebase" => "Rebasing",
        "commit" => "Committing",
        "revert" => "Reverting",
        "cherry-pick" => "Cherry-picking",
        "switch" | "checkout" => "Checking out",
        "reset" => "Resetting",
        // `stash create` only keeps a copy before something else.
        "stash" if args.get(1).is_some_and(|a| *a != "create" && *a != "list") => "Stashing",
        "worktree" if args.get(1).is_some_and(|a| *a != "list") => "Preparing the worktree",
        _ => return None,
    })
}

/// These count for the user when asked to, also when nobody looks at a terminal.
pub(crate) fn counts(command: &str) -> bool {
    matches!(command, "fetch" | "pull" | "push" | "clone" | "merge" | "switch")
}

/// One line of git's own progress: what it is doing, and how far it is where that says something about the end.
/// Outer None for any other line.
fn read(line: &str) -> Option<(&str, Option<f32>)> {
    let line = line.trim().trim_start_matches("remote: ").trim();
    let (what, rest) = line.split_once(':').unwrap_or((line, ""));
    let share = rest.trim().split_once('%').and_then(|(n, _)| n.parse::<f32>().ok()).map(|n| (n / 100.).clamp(0., 1.));
    // Receiving takes nearly all the time, so the two parts of a download fill one bar.
    let share = match what {
        "Receiving objects" => share.map(|s| s * 0.85),
        "Resolving deltas" => share.map(|s| 0.85 + s * 0.15),
        "Unpacking objects" | "Writing objects" | "Updating files" | "Filtering content" => share,
        "Enumerating objects" | "Counting objects" | "Compressing objects" => None,
        _ if line.starts_with("Total ") || line.starts_with("Delta compression using") => return Some(("", None)),
        _ => return None,
    };
    Some((what, share))
}

/// Runs a git command and tells how far it is. Its counting does not stay in the error text.
pub(crate) fn output(command: &mut Command, progress: &Progress) -> std::io::Result<Output> {
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let reader = std::thread::spawn(move || {
        let mut all = Vec::new();
        if let Some(mut out) = out {
            let _ = out.read_to_end(&mut all);
        }
        all
    });
    let (mut stderr, mut line, mut part) = (Vec::new(), Vec::new(), [0u8; 4096]);
    let mut end = |line: &mut Vec<u8>, with: &[u8]| {
        match read(&String::from_utf8_lossy(line)) {
            Some(("", _)) => {}
            Some((what, share)) => progress.say(what, share),
            None => {
                stderr.extend_from_slice(line);
                stderr.extend_from_slice(with);
            }
        }
        line.clear();
    };
    if let Some(mut err) = err {
        loop {
            let n = match err.read(&mut part) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            for &byte in &part[..n] {
                // Git writes over a line by going back to its start.
                if byte == b'\n' || byte == b'\r' { end(&mut line, &[byte]) } else { line.push(byte) }
            }
        }
    }
    end(&mut line, b"");
    Ok(Output { status: child.wait()?, stdout: reader.join().unwrap_or_default(), stderr })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vcs::tests::{repo, save};

    #[test]
    fn reads_what_git_counts() {
        assert_eq!(read("remote: Compressing objects:  45% (9/20)"), Some(("Compressing objects", None)));
        assert_eq!(read("Receiving objects:  50% (10/20), 1.20 MiB | 2.40 MiB/s"), Some(("Receiving objects", Some(0.425))));
        assert_eq!(read("Resolving deltas: 100% (5/5), done."), Some(("Resolving deltas", Some(1.))));
        assert_eq!(read("Updating files:  20% (2/10)"), Some(("Updating files", Some(0.2))));
        assert_eq!(read(" ! [rejected]        main -> main (fetch first)"), None);
        assert_eq!(read("remote: Permission to a/b.git denied to c."), None);
    }

    #[test]
    fn a_download_counts_and_an_error_stays_clean() {
        let (from, folder) = repo("progress");
        for i in 0..40 {
            save(&from, &format!("f{i}.txt"), &format!("{i}\n").repeat(50), "More");
        }
        let to = from.root.with_file_name(format!("{}-copy", from.root.file_name().unwrap().to_string_lossy()));
        let _ = std::fs::remove_dir_all(&to);
        let progress = Progress::new("");
        crate::git::Repo::clone_from(&format!("file://{}", from.root.display()), &to, &progress).unwrap();
        assert_eq!(progress.told(), Told { title: "Cloning".into(), detail: "Resolving deltas".into(), share: Some(1.) });

        // A push that the server refuses says why, and nothing about counting.
        let copy = crate::git::Repo::find(&to).unwrap().with(progress.clone());
        copy.run(&["config", "user.name", "a"]).unwrap();
        copy.run(&["config", "user.email", "a@example.com"]).unwrap();
        save(&from, "theirs.txt", "1\n", "Theirs");
        save(&copy, "ours.txt", "2\n", "Ours");
        let error = copy.push().unwrap_err().to_string();
        assert!(error.contains("[rejected]") && !error.contains("objects:"), "{error}");
        assert_eq!(progress.told().title, "Pushing");

        // Git counts a download from a hundred objects on.
        for i in 0..120 {
            std::fs::write(from.root.join(format!("many{i}.txt")), format!("many {i}\n")).unwrap();
        }
        save(&from, "theirs.txt", "2\n", "Many");
        copy.fetch().unwrap();
        assert_eq!(progress.told().title, "Fetching");
        assert!(progress.told().share.is_some_and(|s| s >= 0.85), "{:?}", progress.told());
        // Git does not pass the counting on when it fetches from several, so nothing is claimed then.
        copy.run(&["remote", "add", "second", &from.root.to_string_lossy()]).unwrap();
        copy.fetch().unwrap();
        assert_eq!(progress.told().share, None);
        assert!(!progress.is_over());
        drop(copy);
        assert!(progress.is_over());
        let _ = std::fs::remove_dir_all(&to);
        drop(folder);
    }
}
