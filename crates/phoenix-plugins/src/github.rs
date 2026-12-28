//! GitHub: pull requests, their checks and the latest runs. GitHub's own `gh` does the talking, so its login is used
//! and none is kept here. Nothing is changed on GitHub from this window.
use crate::kit::{App, Plugin, ago, instant, output, quoted, ui};
use anyhow::{Result, bail};
use serde_json::{Value, json};

#[derive(Default)]
pub struct GitHub {
    data: Value,
    chosen: Option<Value>,
    busy: bool,
    asked: u64,
}

const FIELDS: &str = "number,title,author,headRefName,isDraft,reviewDecision,statusCheckRollup,updatedAt,url,additions,deletions";

/// `good`, `bad`, `waiting` or nothing, for all checks of a pull request together.
pub fn checks(rollup: &Value) -> (&'static str, String) {
    let all: Vec<&Value> = rollup.as_array().into_iter().flatten().collect();
    let word = |v: &Value| v["conclusion"].as_str().filter(|c| !c.is_empty()).or(v["state"].as_str()).or(v["status"].as_str()).unwrap_or_default().to_uppercase();
    let is = |v: &Value, words: &[&str]| words.contains(&word(v).as_str());
    let failed = all.iter().filter(|v| is(v, &["FAILURE", "ERROR", "TIMED_OUT", "CANCELLED", "ACTION_REQUIRED", "STARTUP_FAILURE"])).count();
    let done = all.iter().filter(|v| is(v, &["SUCCESS", "NEUTRAL", "SKIPPED"])).count();
    if all.is_empty() { ("", String::new()) } else if failed > 0 { ("bad", format!("{failed} of {} checks failed", all.len())) } else if done == all.len() { ("good", "checks passed".into()) } else { ("waiting", format!("{done} of {} checks done", all.len())) }
}

fn when(v: &Value) -> String {
    v.as_str().and_then(instant).map(ago).unwrap_or_default()
}

fn run_tone(run: &Value) -> &'static str {
    match (run["status"].as_str(), run["conclusion"].as_str()) { (Some("completed"), Some("success")) => "good", (Some("completed"), Some("skipped" | "neutral" | "cancelled")) => "", (Some("completed"), _) => "bad", _ => "waiting" }
}

impl GitHub {
    fn ask(&mut self, app: &App) -> Result<()> {
        if self.busy { return Ok(()) }
        let root = app.root()?;
        (self.busy, self.asked) = (true, crate::kit::seconds_now());
        app.work(move || {
            let gh = |args: &[&str]| output(&root, "gh", args).map(|t| serde_json::from_str::<Value>(&t).unwrap_or_default());
            let prs = match gh(&["pr", "list", "--limit", "40", "--json", FIELDS]) { Ok(v) => v, Err(e) => return json!({ "error": e.to_string() }) };
            let mine = gh(&["pr", "view", "--json", FIELDS]).unwrap_or_default();
            let runs = gh(&["run", "list", "--limit", "20", "--json", "databaseId,displayTitle,workflowName,headBranch,status,conclusion,updatedAt,url"]).unwrap_or_default();
            json!({ "data": { "prs": prs, "mine": mine, "runs": runs } })
        });
        Ok(())
    }

    fn pr(v: &Value) -> Value {
        let (tone, words) = checks(&v["statusCheckRollup"]);
        let review = match v["reviewDecision"].as_str() { Some("APPROVED") => "approved", Some("CHANGES_REQUESTED") => "changes asked", _ if v["isDraft"] == true => "draft", _ => "" };
        let detail: Vec<String> = [words, review.into(), v["author"]["login"].as_str().unwrap_or_default().into(), when(&v["updatedAt"])].into_iter().filter(|p| !p.is_empty()).collect();
        ui::tone(ui::row(format!("#{} {}", v["number"], v["title"].as_str().unwrap_or_default()), detail.join(" · "), "merge", "pr", v["number"].clone()), tone)
    }
}

impl Plugin for GitHub {
    fn panel(&mut self, app: &mut App, _: &str) -> Result<Value> {
        if let Some(pr) = &self.chosen {
            let (tone, words) = checks(&pr["statusCheckRollup"]);
            let mut rows = vec![
                ui::bar(vec![ui::button("Back", "back", Value::Null), ui::primary("See the changes", "changes", pr["number"].clone()), ui::button("Check out", "checkout", pr["number"].clone()), ui::button("On GitHub", "web", pr["url"].clone())]),
                ui::heading(format!("#{} {}", pr["number"], pr["title"].as_str().unwrap_or_default())),
                ui::muted(format!("{} · {} · +{} −{}", pr["author"]["login"].as_str().unwrap_or_default(), pr["headRefName"].as_str().unwrap_or_default(), pr["additions"], pr["deletions"])),
            ];
            if !words.is_empty() { rows.push(ui::tone(ui::text(words), tone)) }
            if let Some(body) = pr["body"].as_str().filter(|b| !b.trim().is_empty()) { rows.push(json!({ "type": "markdown", "text": body.chars().take(6000).collect::<String>() })) }
            for check in pr["statusCheckRollup"].as_array().into_iter().flatten() {
                let (tone, _) = checks(&json!([check]));
                rows.push(ui::tone(ui::row(check["name"].as_str().or(check["context"].as_str()).unwrap_or("check"), "", if tone == "good" { "check" } else if tone == "bad" { "close" } else { "more" }, "web", check["detailsUrl"].as_str().or(check["targetUrl"].as_str()).map_or(Value::Null, |u| json!(u))), tone));
            }
            let files: Vec<&Value> = pr["files"].as_array().into_iter().flatten().collect();
            if !files.is_empty() { rows.push(ui::heading("Files")) }
            rows.extend(files.into_iter().take(200).map(|f| ui::row(f["path"].as_str().unwrap_or_default(), format!("+{} −{}", f["additions"], f["deletions"]), "file", "file", f["path"].clone())));
            return Ok(ui::column(rows));
        }
        if let Some(error) = self.data["error"].as_str() {
            let help = if error.contains("not installed") { "This window uses GitHub's own command. Install it with `brew install gh`, then run `gh auth login`." } else if error.contains("auth") || error.contains("login") { "Run `gh auth login` in the terminal once." } else { error };
            return Ok(ui::column(vec![json!({ "type": "markdown", "text": help }), ui::button("Try again", "again", Value::Null)]));
        }
        if self.data.is_null() {
            self.ask(app)?;
            return Ok(ui::muted("Asking GitHub…"));
        }
        let mut rows = vec![ui::bar(vec![ui::button(if self.busy { "Asking…" } else { "Refresh" }, "again", Value::Null)])];
        let mine = &self.data["mine"];
        if mine["number"].is_number() {
            rows.push(ui::heading("This branch"));
            rows.push(Self::pr(mine));
        }
        let prs: Vec<&Value> = self.data["prs"].as_array().into_iter().flatten().filter(|p| p["number"] != mine["number"]).collect();
        rows.push(ui::heading("Open pull requests"));
        if prs.is_empty() { rows.push(ui::muted("None")) }
        rows.extend(prs.into_iter().map(Self::pr));
        let runs: Vec<&Value> = self.data["runs"].as_array().into_iter().flatten().collect();
        if !runs.is_empty() { rows.push(ui::heading("Latest runs")) }
        rows.extend(runs.into_iter().map(|r| {
            let tone = run_tone(r);
            let row = ui::row(r["displayTitle"].as_str().unwrap_or_default(), format!("{} · {} · {}", r["workflowName"].as_str().unwrap_or_default(), r["headBranch"].as_str().unwrap_or_default(), when(&r["updatedAt"])), "play", if tone == "bad" { "log" } else { "web" }, if tone == "bad" { r["databaseId"].clone() } else { r["url"].clone() });
            ui::tone(row, tone)
        }));
        Ok(ui::column(rows))
    }

    fn action(&mut self, app: &mut App, name: &str, value: &Value) -> Result<()> {
        let (root, number) = (app.root()?, value.as_u64().map(|n| n.to_string()).unwrap_or_default());
        match name {
            "again" => self.ask(app)?,
            "back" => self.chosen = None,
            "web" => return match value.as_str() { Some(url) => app.browse(url), None => Ok(()) },
            "file" => return app.open(value.as_str().unwrap_or_default(), None).or_else(|_| { app.say("That file is not in this branch. Check the pull request out first."); Ok(()) }),
            "checkout" => return app.run(&format!("gh pr checkout {}", quoted(&number))),
            "pr" => {
                app.work(move || output(&root, "gh", &["pr", "view", &number, "--json", &format!("{FIELDS},body,files")]).map_or_else(|e| json!({ "failed": e.to_string() }), |t| json!({ "pr": serde_json::from_str::<Value>(&t).unwrap_or_default() })));
                return Ok(());
            }
            "changes" => {
                app.work(move || output(&root, "gh", &["pr", "diff", &number]).map_or_else(|e| json!({ "failed": e.to_string() }), |t| json!({ "diff": t })));
                return Ok(());
            }
            "log" => {
                app.say("Fetching what failed…");
                app.work(move || output(&root, "gh", &["run", "view", &number, "--log-failed"]).map_or_else(|e| json!({ "failed": e.to_string() }), |t| json!({ "log": t })));
                return Ok(());
            }
            _ => bail!("unknown {name}"),
        }
        app.show(self, "github")
    }

    fn event(&mut self, app: &mut App, _: &str, _: &str) -> Result<()> {
        // A push or a new branch changes the picture, but not every file does.
        if !self.data.is_null() && crate::kit::seconds_now() > self.asked + 120 { self.ask(app)? }
        Ok(())
    }

    fn command(&mut self, app: &mut App, _: &str, _: &Value) -> Result<()> {
        app.reveal("github");
        self.ask(app)
    }

    fn done(&mut self, app: &mut App, mut answer: Value) -> Result<()> {
        if let Some(error) = answer["failed"].as_str() { bail!("{error}") }
        if let Some(diff) = answer["diff"].as_str() { return app.scratch("diff", diff) }
        if let Some(log) = answer["log"].as_str() {
            // `job<tab>step<tab>time text` on every line; the end is where it broke.
            let lines: Vec<&str> = log.lines().map(|l| l.splitn(3, '\t').last().unwrap_or(l)).collect();
            return app.scratch("log", &lines[lines.len().saturating_sub(1500)..].join("\n"));
        }
        if answer["pr"].is_object() { self.chosen = Some(answer["pr"].take()) } else {
            self.busy = false;
            self.data = if answer["error"].is_string() { answer } else { answer["data"].take() };
        }
        app.show(self, "github")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_up_checks_of_both_kinds() {
        assert_eq!(checks(&json!([{ "conclusion": "SUCCESS" }, { "state": "SUCCESS" }, { "conclusion": "SKIPPED" }])), ("good", "checks passed".into()));
        assert_eq!(checks(&json!([{ "conclusion": "FAILURE" }, { "status": "IN_PROGRESS", "conclusion": "" }])).0, "bad");
        assert_eq!(checks(&json!([{ "conclusion": "SUCCESS" }, { "status": "QUEUED", "conclusion": "" }])), ("waiting", "1 of 2 checks done".into()));
        assert_eq!(checks(&Value::Null).0, "");
    }
}
