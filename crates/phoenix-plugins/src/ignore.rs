//! Ignore Files: why a file is ignored, rules without typing them, GitHub's own templates, and the usual trap of a
//! rule for a file Git already follows. The index of the repository is changed only after a question.
use crate::kit::{App, Marks, Plugin, count};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::process::Command;

pub struct Ignore;

fn git(app: &App, args: &[&str]) -> Result<String> {
    let root = app.root.as_ref().context("open a project first")?;
    let out = Command::new("git").arg("-C").arg(root).args(args).output().context("git is not installed")?;
    // `check-ignore` says 1 when nothing is ignored, which is an answer.
    if !out.status.success() && out.status.code() != Some(1) {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn is_ignore(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.starts_with('.') && name.ends_with("ignore")
}

/// Files Git follows although a rule covers them, by the file and line of the rule.
fn followed(app: &App) -> Result<BTreeMap<(String, usize), Vec<String>>> {
    let files = git(app, &["ls-files", "-ci", "--exclude-standard"])?;
    let mut out: BTreeMap<(String, usize), Vec<String>> = BTreeMap::new();
    let files: Vec<&str> = files.lines().take(2000).collect();
    for part in files.chunks(200) {
        let args: Vec<&str> = ["check-ignore", "-v", "--no-index", "--"].into_iter().chain(part.iter().copied()).collect();
        for line in git(app, &args)?.lines() {
            if let Some((source, number, _, path)) = verdict(line) {
                out.entry((source, number)).or_default().push(path);
            }
        }
    }
    Ok(out)
}

/// `.gitignore:3:*.log<tab>a/b.log`
fn verdict(line: &str) -> Option<(String, usize, String, String)> {
    let (rule, path) = line.split_once('\t')?;
    let mut parts = rule.splitn(3, ':');
    Some((parts.next()?.into(), parts.next()?.parse().ok()?, parts.next()?.into(), path.into()))
}

/// Rules that cover one file, from narrow to wide.
pub fn rules_for(path: &str) -> Vec<(String, String)> {
    let special = |t: &str| t.replace('\\', "\\\\").replace('*', "\\*").replace('[', "\\[").replace('?', "\\?");
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    let mut out = vec![(format!("/{}", special(path)), "only this file".to_string())];
    if !folder.is_empty() {
        out.push((special(name), format!("every {name}, in any folder")));
        out.push((format!("/{}/", special(folder)), "the whole folder".into()));
    }
    if let Some((stem, extension)) = name.rsplit_once('.') && !stem.is_empty() {
        out.push((format!("*.{extension}"), format!("every .{extension} file")));
        if !folder.is_empty() {
            out.push((format!("/{}/*.{extension}", special(folder)), format!("every .{extension} file in {folder}")));
        }
    }
    out
}

fn add(app: &mut App, file: &str, title: &str, rules: &str) -> Result<usize> {
    let full = app.root.clone().context("open a project first")?.join(file);
    let created = !full.exists();
    if created {
        if let Some(folder) = full.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(&full, "")?;
    }
    let old = app.text(Some(file))?;
    let have: std::collections::HashSet<&str> = old.lines().map(str::trim).collect();
    // Comments stay with their rules; a rule that is there already is not repeated.
    let new: Vec<&str> = rules.lines().map(str::trim_end).filter(|l| l.is_empty() || l.starts_with('#') || !have.contains(l)).collect();
    let added = new.iter().filter(|l| !l.is_empty() && !l.starts_with('#')).count();
    if added == 0 {
        return Ok(0);
    }
    let gap = if old.is_empty() { "" } else if title.is_empty() { if old.ends_with('\n') { "" } else { "\n" } } else if old.ends_with('\n') { "\n" } else { "\n\n" };
    let head = if title.is_empty() { String::new() } else { format!("# {title}\n") };
    app.set_text(Some(file), &old, &format!("{old}{gap}{head}{}\n", new.join("\n").trim_end()))?;
    Ok(added)
}

fn check(app: &mut App, path: &str) -> Result<()> {
    if !is_ignore(path) {
        return Ok(());
    }
    let text = app.text(Some(path))?;
    let (mut marks, mut problems, mut seen) = (Marks::default(), Vec::new(), BTreeMap::new());
    for (i, line) in text.lines().enumerate() {
        let rule = line.trim_end();
        if rule.trim_start().starts_with('#') {
            marks.color(i + 1, 0..line.len(), "comment");
            continue;
        }
        if rule.is_empty() {
            continue;
        }
        for (at, c) in rule.char_indices() {
            match c {
                '!' if at == 0 => marks.color(i + 1, 0..1, "keyword"),
                '*' | '?' | '[' | ']' => marks.color(i + 1, at..at + 1, "escape"),
                '/' => marks.color(i + 1, at..at + 1, "operator"),
                _ => {}
            }
        }
        if let Some(first) = seen.insert(rule.to_string(), i + 1) {
            problems.push((i + 1, format!("The same rule is on line {first}"), "info"));
        }
    }
    if path.ends_with(".gitignore") {
        for ((source, line), files) in followed(app).unwrap_or_default() {
            if source == path {
                let more = if files.len() > 1 { format!(" and {} more", files.len() - 1) } else { String::new() };
                problems.push((line, format!("Git already follows {}{more}, so this rule changes nothing for it. Stop Following Ignored Files fixes that.", files[0]), "warning"));
            }
        }
    }
    app.decorate(path, marks);
    app.problems(path, problems);
    Ok(())
}

impl Plugin for Ignore {
    fn event(&mut self, app: &mut App, _: &str, path: &str) -> Result<()> {
        check(app, path)
    }

    fn command(&mut self, app: &mut App, id: &str, context: &Value) -> Result<()> {
        let path = context["path"].as_str().unwrap_or_default().to_string();
        match id {
            "why" => {
                if path.is_empty() { bail!("open the file first") }
                let line = git(app, &["check-ignore", "-v", "--no-index", "--", &path])?;
                let Some((source, number, rule, _)) = line.lines().next().and_then(verdict) else {
                    app.say(format!("No rule ignores {path}"));
                    return Ok(());
                };
                let follows = !git(app, &["ls-files", "--", &path])?.is_empty();
                if rule.starts_with('!') {
                    app.say(format!("{rule} in {source} keeps it, whatever other rules say"));
                } else if follows {
                    app.say(format!("{rule} in {source} matches, but Git follows the file already"));
                } else {
                    app.say(format!("Ignored by {rule} in {source}"));
                }
                // Rules from outside the project, such as the global file, may have an absolute path.
                app.open(&source, Some(number)).or_else(|_| { app.say(format!("Ignored by {rule} in {source}, line {number}")); Ok(()) })
            }
            "add" => {
                if path.is_empty() { bail!("open the file first") }
                let rules = rules_for(&path);
                let Some(i) = app.pick(&format!("Ignore {path}"), &rules)? else { return Ok(()) };
                let mut targets = vec![(".gitignore".to_string(), "for everyone".to_string()), (".git/info/exclude".into(), "only for you, never committed".into())];
                for other in [".dockerignore", ".npmignore", ".ignore"] {
                    if app.root.as_ref().is_some_and(|r| r.join(other).exists()) {
                        targets.push((other.into(), String::new()));
                    }
                }
                let Some(t) = app.pick("Write the rule into", &targets)? else { return Ok(()) };
                let target = targets[t].0.clone();
                let added = add(app, &target, "", &rules[i].0)?;
                app.say(if added > 0 { format!("{} is in {target} now", rules[i].0) } else { format!("{target} has this rule already") });
                Ok(())
            }
            "template" => {
                app.status("Asking GitHub for its templates…");
                app.work(|| json!({ "list": fetch("https://api.github.com/gitignore/templates") }));
                Ok(())
            }
            "stop" => {
                let all: Vec<String> = followed(app)?.into_values().flatten().collect();
                if all.is_empty() {
                    app.say("Git follows no ignored file");
                    return Ok(());
                }
                let shown = all.iter().take(12).cloned().collect::<Vec<_>>().join("\n") + if all.len() > 12 { "\n…" } else { "" };
                if !app.confirm(&format!("Stop following {}?", count(all.len(), "file")), &format!("They stay on your disk. The next commit removes them for everyone else.\n\n{shown}"), "Stop following")? {
                    return Ok(());
                }
                for part in all.chunks(200) {
                    let args: Vec<&str> = ["rm", "--cached", "-q", "--"].into_iter().chain(part.iter().map(String::as_str)).collect();
                    git(app, &args)?;
                }
                app.say("Done. Commit when you are ready.");
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn done(&mut self, app: &mut App, answer: Value) -> Result<()> {
        app.status("");
        if let Some(text) = answer["list"].as_str() {
            let names: Vec<String> = serde_json::from_str(text).map_err(|_| anyhow!("GitHub could not be asked for its templates"))?;
            let Some(i) = app.pick("Add a template to .gitignore", &names.iter().map(|n| (n.clone(), String::new())).collect::<Vec<_>>())? else { return Ok(()) };
            let name = names[i].clone();
            app.work(move || json!({ "name": name, "one": fetch(&format!("https://api.github.com/gitignore/templates/{name}")) }));
            return Ok(());
        }
        let name = answer["name"].as_str().unwrap_or_default();
        let one: Value = serde_json::from_str(answer["one"].as_str().unwrap_or_default()).map_err(|_| anyhow!("GitHub did not send the template"))?;
        let added = add(app, ".gitignore", name, one["source"].as_str().unwrap_or_default())?;
        app.open(".gitignore", None)?;
        app.say(if added > 0 { format!("Added {} for {name}", count(added, "rule")) } else { format!("Every rule for {name} is there already") });
        Ok(())
    }
}

/// Always the current templates: copies inside a plugin grow old.
fn fetch(address: &str) -> Option<String> {
    let out = Command::new("curl").args(["-sSfL", "--max-time", "15", "-H", "User-Agent: phoenix-ide", "--", address]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_rules_from_narrow_to_wide() {
        let rules: Vec<String> = rules_for("logs/app[1].log").into_iter().map(|r| r.0).collect();
        assert_eq!(rules, ["/logs/app\\[1].log", "app\\[1].log", "/logs/", "*.log", "/logs/*.log"]);
        assert_eq!(rules_for(".env").len(), 1);
        assert_eq!(verdict(".gitignore:3:*.log\ta/b.log").unwrap(), (".gitignore".into(), 3, "*.log".into(), "a/b.log".into()));
        assert!(is_ignore("a/.dockerignore") && !is_ignore("ignore.rs"));
    }
}
