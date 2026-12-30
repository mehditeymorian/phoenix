//! Installing language servers and debuggers, always after showing what will run.
use super::navigate::{glyph, item};
use super::*;
use crate::picker::{Item, fixed};
use phoenix_core::lsp::Status;
use phoenix_core::pack::Tool as Program;
use phoenix_core::run::Config;
use phoenix_core::tools::{self, Found, Package, Plan};

impl Workspace {
    /// Installs a program that a language needs: the newest version, or the one given.
    pub fn install_tool(&mut self, program: Program, version: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let command = program.command.clone();
        let Some(package) = Package::of(&program) else {
            let Some(script) = program.install else { return self.show_toast(format!("Install {command} and put it on your PATH"), false, cx) };
            let text = format!("{command} comes with your system's own tools, so Phoenix does not keep a copy. This runs:\n\n{script}");
            return self.confirm(&format!("Install {command}?"), &text, "Install", window, cx, move |w, window, cx| {
                let command = command.clone();
                w.run_and_then(Self::install_run(&command, script.clone(), cx), window, cx, move |w, ok, _, cx| w.tool_changed(&command, ok.then(|| format!("{command} is ready")), cx));
            });
        };
        if version.is_none() {
            self.show_toast(format!("Asking for the newest version of {command}…"), false, cx);
        }
        let going = self.begin(&format!("Looking up {command}"), cx);
        let work = cx.background_executor().spawn(async move {
            let _going = going;
            let version = match version {
                Some(version) => version,
                None => package.latest()?,
            };
            package.plan(&version)
        });
        cx.spawn_in(window, async move |this, cx| {
            let plan = work.await;
            let _ = this.update_in(cx, |w, window, cx| match plan {
                Ok(plan) => w.offer_plan(plan, window, cx),
                Err(error) => w.show_toast(format!("{error:#}"), true, cx),
            });
        })
        .detach();
    }

    fn offer_plan(&mut self, plan: Plan, window: &mut Window, cx: &mut Context<Self>) {
        let Plan { command, version, host, script, .. } = &plan;
        let kept = match tools::find(command) {
            Found::Here { version, .. } => format!("{version} stays, so you can go back to it."),
            Found::Theirs(path) => format!("Your own copy in {} stays as it is. Phoenix will use the new one.", path.parent().unwrap_or(&path).display()),
            Found::Missing => "It gets a folder of its own and is used only by Phoenix.".into(),
        };
        let text = format!("Downloaded from {host}. {kept} This runs:\n\n{script}");
        self.toast = None;
        self.confirm(&format!("Install {command} {version}?"), &text, "Install", window, cx, move |w, window, cx| {
            if let Err(error) = plan.prepare() {
                return w.show_toast(format!("{error:#}"), true, cx);
            }
            let plan = plan.clone();
            w.run_and_then(Self::install_run(&plan.command, plan.script.clone(), cx), window, cx, move |w, ok, _, cx| {
                if !ok {
                    return w.show_toast(format!("{} was not installed. The Run window says why.", plan.command), true, cx);
                }
                match plan.finish() {
                    Ok(()) => w.tool_changed(&plan.command, Some(format!("{} {} is ready", plan.command, plan.version)), cx),
                    Err(error) => w.show_toast(format!("{error:#}"), true, cx),
                }
            });
        });
    }

    fn install_run(command: &str, script: String, _: &App) -> Config {
        // Away from the project, whose own settings could change what gets installed.
        Config { name: format!("Install {command}"), kind: "task".into(), command: script, cwd: std::env::temp_dir(), pack: String::new(), file: None, symbol: String::new() }
    }

    /// After a program came, went or changed: the next use starts the new one.
    pub fn tool_changed(&mut self, command: &str, note: Option<String>, cx: &mut Context<Self>) {
        self.project.update(cx, |p, cx| {
            p.servers.stop(command);
            p.servers.retry();
            p.server_status.retain(|_, s| !matches!(s, Status::Missing { .. }));
            cx.notify();
        });
        if let Some(note) = note {
            self.show_toast(note, false, cx);
        }
    }

    pub fn pick_tool_version(&mut self, program: Program, window: &mut Window, cx: &mut Context<Self>) {
        let Some(package) = Package::of(&program) else { return };
        let title = format!("Versions of {}", program.command);
        let work = cx.background_executor().spawn(async move { package.releases() });
        cx.spawn_in(window, async move |this, cx| {
            let releases = work.await;
            let _ = this.update_in(cx, |w, window, cx| {
                let releases = match releases {
                    Ok(releases) => releases,
                    Err(error) => return w.show_toast(format!("{error:#}"), true, cx),
                };
                let (now, before) = match tools::find(&program.command) {
                    Found::Here { version, before } => (Some(version), before),
                    _ => (None, None),
                };
                let items = releases.into_iter().take(200).enumerate().map(|(i, version)| {
                    let here = Some(&version) == before.as_ref();
                    let note = if Some(&version) == now.as_ref() { "in use" } else if here { "still here" } else if i == 0 { "newest" } else { "" };
                    let (program, chosen) = (program.clone(), version.clone());
                    let act = Self::later(cx, move |w, window, cx| {
                        if here {
                            return w.select_tool(&program.command, &chosen, cx);
                        }
                        w.install_tool(program.clone(), Some(chosen.clone()), window, cx)
                    });
                    Item { mono: true, ..item(glyph("package"), version, note, act) }
                });
                let items = items.collect();
                w.pick(&title, "Filter", vec![], 0, "", 460., fixed(items), window, cx);
            });
        })
        .detach();
    }

    pub fn select_tool(&mut self, command: &str, version: &str, cx: &mut Context<Self>) {
        match tools::select(command, version) {
            Ok(()) => self.tool_changed(command, Some(format!("Using {command} {version}")), cx),
            Err(error) => self.show_toast(format!("{error:#}"), true, cx),
        }
    }
}
