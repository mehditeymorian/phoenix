//! Docker: containers, images and Compose in one window. The user's own `docker` command does the work, so it speaks
//! the version their daemon speaks and uses their contexts and logins.
use crate::kit::{App, Plugin, count, quoted, ui};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

#[derive(Default)]
pub struct Docker {
    /// Tells of changes while the window is open, instead of asking again and again.
    events: Option<Child>,
    busy: Option<String>,
}

fn docker(args: &[&str]) -> Result<String> {
    let out = Command::new("docker").args(args).output().context("Docker's command is not installed")?;
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if text.contains("Cannot connect") || text.contains("failed to connect") || text.contains("Is the docker daemon running") {
            bail!("Docker is not running. Start Docker Desktop, OrbStack or Colima, then refresh.");
        }
        bail!("{}", text.lines().last().unwrap_or("docker failed"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[derive(Debug, PartialEq, Clone)]
pub struct Container {
    pub id: String,
    pub name: String,
    pub image: String,
    pub state: String,
    pub status: String,
    pub ports: String,
    pub project: String,
}

/// One JSON object per line, as `docker ps --format '{{json .}}'` writes it. Podman writes one list.
pub fn containers(text: &str) -> Vec<Container> {
    let lines: Vec<Value> = match serde_json::from_str::<Value>(text) { Ok(Value::Array(all)) => all, _ => text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect() };
    let mut out: Vec<Container> = lines
        .iter()
        .map(|v| {
            let text = |key: &str| match &v[key] { Value::String(s) => s.clone(), Value::Array(a) => a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "), _ => String::new() };
            let labels = text("Labels");
            let project = labels.split(',').find_map(|l| l.strip_prefix("com.docker.compose.project=")).map(str::to_string).or_else(|| v["Labels"]["com.docker.compose.project"].as_str().map(str::to_string));
            Container { id: if text("ID").is_empty() { text("Id") } else { text("ID") }, name: text("Names"), image: text("Image"), state: text("State").to_lowercase(), status: text("Status"), ports: ports(&text("Ports")), project: project.unwrap_or_default() }
        })
        .collect();
    out.sort_by(|a, b| (a.project.is_empty(), &a.project, a.state != "running", &a.name).cmp(&(b.project.is_empty(), &b.project, b.state != "running", &b.name)));
    out
}

/// `0.0.0.0:8080->80/tcp, [::]:8080->80/tcp` is `8080→80`.
fn ports(text: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for port in text.split(',').map(str::trim) {
        if let Some((host, inside)) = port.split_once("->") {
            let host = host.rsplit(':').next().unwrap_or(host);
            let one = format!("{host}→{}", inside.trim_end_matches("/tcp"));
            if !out.contains(&one) { out.push(one) }
        }
    }
    out.join(" ")
}

const COMPOSE: [&str; 4] = ["compose.yaml", "compose.yml", "docker-compose.yaml", "docker-compose.yml"];

impl Docker {
    fn watch(&mut self, app: &App) {
        if self.events.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None))) {
            return;
        }
        let child = Command::new("docker").args(["events", "--format", "{{.Type}} {{.Action}}"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
        let Ok(mut child) = child else { return };
        if let Some(out) = child.stdout.take() {
            let wake = app.waker();
            std::thread::spawn(move || {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    // Health checks run a command every few seconds.
                    if !line.contains("exec_") && !line.contains("health_status") && !line.contains(" top") && !wake(json!("changed")) {
                        break;
                    }
                }
            });
        }
        self.events = Some(child);
    }

    /// Does something that may take a while, then draws again.
    fn act(&mut self, app: &mut App, doing: String, args: Vec<String>) -> Result<()> {
        self.busy = Some(doing);
        app.show(self, "docker")?;
        app.work(move || match docker(&args.iter().map(String::as_str).collect::<Vec<_>>()) {
            Ok(_) => json!("done"),
            Err(error) => json!({ "error": error.to_string() }),
        });
        Ok(())
    }
}

impl Drop for Docker {
    fn drop(&mut self) {
        if let Some(mut child) = self.events.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn compose_file(app: &mut App) -> Result<String> {
    let files: Vec<String> = app.files()?.into_iter().filter(|f| COMPOSE.contains(&f.rsplit('/').next().unwrap_or(f))).collect();
    match files.len() {
        0 => bail!("there is no compose file in this project"),
        1 => Ok(files[0].clone()),
        _ => app.pick("Which compose file", &files.iter().map(|f| (f.clone(), String::new())).collect::<Vec<_>>())?.map(|i| files[i].clone()).ok_or_else(|| anyhow!("no file was chosen")),
    }
}

impl Plugin for Docker {
    fn command(&mut self, app: &mut App, id: &str, context: &Value) -> Result<()> {
        match id {
            "up" => { let file = compose_file(app)?; app.run(&format!("docker compose -f {} up --build --detach --remove-orphans", quoted(&file))) }
            "down" => { let file = compose_file(app)?; app.run(&format!("docker compose -f {} down", quoted(&file))) }
            "build" => {
                let is = |f: &str| f.rsplit('/').next().is_some_and(|n| n.starts_with("Dockerfile") || n.ends_with(".dockerfile") || n == "Containerfile");
                let file = match context["path"].as_str().filter(|p| is(p)) {
                    Some(open) => open.to_string(),
                    None => {
                        let files: Vec<String> = app.files()?.into_iter().filter(|f| is(f)).collect();
                        match files.len() {
                            0 => bail!("there is no Dockerfile in this project"),
                            1 => files[0].clone(),
                            _ => match app.pick("Which Dockerfile", &files.iter().map(|f| (f.clone(), String::new())).collect::<Vec<_>>())? { Some(i) => files[i].clone(), None => return Ok(()) },
                        }
                    }
                };
                let folder = file.rsplit_once('/').map_or(".", |f| f.0).to_string();
                let own = app.root.as_ref().and_then(|r| r.file_name()).map(|n| n.to_string_lossy().to_lowercase()).unwrap_or("app".into());
                let own: String = own.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
                let Some(tag) = app.input("Name of the image", &format!("{}:dev", own.trim_matches('-')))? else { return Ok(()) };
                app.run(&format!("docker build -t {} -f {} {}", quoted(&tag), quoted(&file), quoted(&folder)))
            }
            _ => Ok(()),
        }
    }

    fn panel(&mut self, app: &mut App, _: &str) -> Result<Value> {
        let mut out = Vec::new();
        if let Some(busy) = &self.busy {
            out.push(ui::muted(format!("{busy}…")));
        }
        let list = match docker(&["ps", "-a", "--no-trunc", "--format", "{{json .}}"]) {
            Ok(text) => containers(&text),
            Err(error) => {
                out.push(ui::text(error.to_string()));
                return Ok(ui::column(out));
            }
        };
        self.watch(app);
        out.push(ui::bar(vec![ui::button("Compose up", "up", Value::Null), ui::button("Build an image…", "build", Value::Null), ui::button("Free space…", "prune", Value::Null)]));
        let mut group = None;
        for c in &list {
            if group != Some(&c.project) {
                group = Some(&c.project);
                out.push(ui::heading(if c.project.is_empty() { "Containers".to_string() } else { c.project.clone() }));
            }
            let running = c.state == "running" || c.state == "paused";
            let name = c.name.strip_prefix(&format!("{}-", c.project)).filter(|_| !c.project.is_empty()).unwrap_or(&c.name).to_string();
            let detail = [c.ports.clone(), c.status.clone()].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("   ");
            let row = ui::row(name, detail, if running { "play-fill" } else { "stop" }, "logs", json!([c.id, c.name]));
            let tone = if c.status.contains("unhealthy") || c.state == "dead" { "bad" } else if running { "good" } else { "" };
            let tools: &[(&str, &str, &str)] = if running { &[("terminal", "Shell inside", "shell"), ("refresh", "Restart", "restart"), ("info", "Everything about it", "inspect"), ("stop", "Stop", "stop")] } else { &[("play", "Start", "start"), ("info", "Everything about it", "inspect"), ("close", "Remove…", "remove")] };
            out.push(ui::tools(ui::tone(row, tone), tools));
        }
        if list.is_empty() {
            out.push(ui::muted("There are no containers."));
        }
        let images = docker(&["images", "--format", "{{json .}}"]).unwrap_or_default();
        let images: Vec<Value> = images.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
        out.push(ui::heading(format!("Images {}", images.len())));
        for image in images.iter().take(300) {
            let text = |key: &str| image[key].as_str().unwrap_or_default();
            let named = text("Repository") != "<none>";
            let name = if named { format!("{}:{}", text("Repository"), text("Tag")) } else { format!("unnamed {}", text("ID").trim_start_matches("sha256:").chars().take(12).collect::<String>()) };
            let target = if named { name.clone() } else { text("ID").to_string() };
            out.push(ui::tools(ui::row(name, format!("{}   {}", text("Size"), text("CreatedSince")), "package", "", json!([target, target])), &[("play", "Run a container from it", "run"), ("info", "Everything about it", "inspect"), ("close", "Remove…", "remove-image")]));
        }
        Ok(ui::column(out))
    }

    fn closed(&mut self, _: &str) {
        if let Some(mut child) = self.events.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn done(&mut self, app: &mut App, answer: Value) -> Result<()> {
        if answer != "changed" {
            self.busy = None;
        }
        if let Some(error) = answer["error"].as_str() {
            app.fail(error);
        }
        app.show(self, "docker")
    }

    fn action(&mut self, app: &mut App, name: &str, value: &Value) -> Result<()> {
        let (id, called) = (value[0].as_str().unwrap_or_default().to_string(), value[1].as_str().unwrap_or_default().to_string());
        match name {
            "up" | "build" => self.command(app, name, &Value::Null),
            "logs" => app.run(&format!("docker logs --follow --tail 500 {}", quoted(&called))),
            // bash where there is one, else sh.
            "shell" => app.run(&format!("docker exec -it {} sh -c 'command -v bash >/dev/null && exec bash || exec sh'", quoted(&called))),
            "run" => app.run(&format!("docker run --rm -it {}", quoted(&called))),
            "inspect" => { let text = docker(&["inspect", &id])?; app.scratch("json", &text) }
            "start" | "stop" | "restart" => self.act(app, format!("{} {called}", match name { "start" => "Starting", "stop" => "Stopping", _ => "Restarting" }), vec![name.into(), id]),
            "remove" => {
                if app.confirm(&format!("Remove {called}?"), "What was written inside the container is lost. Its volumes stay.", "Remove")? { return self.act(app, format!("Removing {called}"), vec!["rm".into(), id]) }
                Ok(())
            }
            "remove-image" => {
                if app.confirm(&format!("Remove {called}?"), "It has to be pulled or built again to be used.", "Remove")? { return self.act(app, format!("Removing {called}"), vec!["rmi".into(), id]) }
                Ok(())
            }
            "prune" => {
                let sizes = docker(&["system", "df", "--format", "{{.Type}}: {{.Reclaimable}}"])?;
                let choices = [("Stopped containers", "container"), ("Images without a name", "image"), ("Build cache", "builder")];
                let detail = |what: &str| sizes.lines().find(|l| l.starts_with(what)).and_then(|l| l.split_once(": ")).map(|l| format!("up to {}", l.1)).unwrap_or_default();
                let shown: Vec<_> = choices.iter().zip(["Containers", "Images", "Build Cache"]).map(|(c, d)| (c.0.to_string(), detail(d))).collect();
                let Some(i) = app.pick("Free space by removing", &shown)? else { return Ok(()) };
                if app.confirm(&format!("Remove: {}?", choices[i].0.to_lowercase()), "This covers everything on this computer, not only this project. Volumes stay.", "Remove")? {
                    return self.act(app, "Freeing space".into(), vec![choices[i].1.into(), "prune".into(), "--force".into()]);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

/// For the notes beside a compose file; kept small on purpose.
pub fn summary(list: &[Container]) -> String {
    format!("{} running", count(list.iter().filter(|c| c.state == "running").count(), "container"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_docker_writes() {
        let text = r#"{"Command":"\"nginx\"","ID":"a1","Image":"nginx","Labels":"maintainer=x,com.docker.compose.project=shop,com.docker.compose.service=web","Names":"shop-web-1","Ports":"0.0.0.0:8080->80/tcp, [::]:8080->80/tcp, 443/tcp","State":"running","Status":"Up 2 hours"}
{"ID":"b2","Image":"redis","Labels":"","Names":"lone","Ports":"","State":"exited","Status":"Exited (0) 3 days ago"}
{"ID":"c3","Image":"pg","Labels":"com.docker.compose.project=shop","Names":"shop-db-1","Ports":"5432/tcp","State":"exited","Status":"Exited (1)"}"#;
        let all = containers(text);
        assert_eq!(all.iter().map(|c| (c.name.as_str(), c.project.as_str(), c.ports.as_str())).collect::<Vec<_>>(), [("shop-web-1", "shop", "8080→80"), ("shop-db-1", "shop", ""), ("lone", "", "")]);
        assert_eq!(summary(&all), "1 container running");
    }
}
