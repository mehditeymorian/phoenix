//! Things Phoenix looks after by itself: saving, suggesting what a file needs, the state of the open file, and
//! its own updates.
use super::*;
use crate::settings::Settings;
use crate::theme::Theme;
use crate::ui::*;
use crate::updates::{self, Updates};
use gpui::prelude::FluentBuilder as _;
use phoenix_core::lsp::Status;
use phoenix_core::pack;
use std::sync::{Arc, OnceLock};

/// What a file could use, in the order it helps.
enum Need {
    Language(Arc<pack::Manifest>, PathBuf),
    Program(pack::Tool, String),
    Plugin(PathBuf, phoenix_core::plugin::Manifest),
}

impl Workspace {
    // ---------------------------------------------------------------- saving

    /// Saves once the user has paused. Formatting waits for a save they ask for, so code never moves while they type.
    pub(super) fn save_soon(&mut self, cx: &mut Context<Self>) {
        let seconds = Settings::of(cx).autosave_seconds;
        if seconds == 0 {
            return;
        }
        self.autosave = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(seconds)).await;
            let _ = this.update(cx, |this, cx| {
                for buffer in this.project.read(cx).dirty_buffers(cx) {
                    if !buffer.read(cx).conflict {
                        this.project.update(cx, |p, cx| p.save_with(buffer, false, cx)).detach();
                    }
                }
            });
        });
    }

    // ---------------------------------------------------------------- what a file needs

    fn need(&self, path: &Path, cx: &App) -> Option<Need> {
        let project = self.project.read(cx);
        let quiet = &Settings::of(cx).quiet;
        // Asked on every frame, so the list is read from the settings folder only when plugins change.
        if let Some((path, m)) = self.plugins.read(cx).offered.iter().find(|(_, m)| m.is_for(path) && !quiet.contains(&format!("plugin {}", m.id))) {
            return Some(Need::Plugin(path.clone(), m.clone()));
        }
        let Some(manifest) = project.packs.for_path(path) else {
            // Asked on every frame, and it cannot change while the app runs.
            static SHIPPED: OnceLock<Vec<(Arc<pack::Manifest>, PathBuf)>> = OnceLock::new();
            let shipped = SHIPPED.get_or_init(pack::catalog);
            let (found, dir) = shipped.iter().find(|(m, _)| pack::find_for_path(std::iter::once(m), path).is_some())?;
            return (!quiet.contains(&format!("language {}", found.id))).then(|| Need::Language(found.clone(), dir.clone()));
        };
        let program = manifest.server.clone()?;
        let missing = project.server_status.values().any(|s| matches!(s, Status::Missing { command, .. } if *command == program.command));
        (missing && !quiet.contains(&format!("program {}", program.command))).then(|| Need::Program(program, manifest.name.clone()))
    }

    /// A line above the file that offers what is missing, and can be sent away for good.
    pub(super) fn suggestion(&self, path: &Path, cx: &mut Context<Self>) -> Option<Div> {
        let theme = Theme::of(cx).clone();
        let need = self.need(path, cx)?;
        let (text, label, key) = match &need {
            Need::Language(m, _) => (format!("Phoenix can colour, index and navigate {} files.", m.name), format!("Add {}", m.name), format!("language {}", m.id)),
            Need::Program(p, name) => (format!("Completion and problems in {name} come from {}, which is not installed.", p.command), "Install…".into(), format!("program {}", p.command)),
            Need::Plugin(..) => Default::default(),
        };
        let (text, label, key) = match &need {
            Need::Plugin(_, m) => (m.offer.clone(), format!("Add {}", m.name), format!("plugin {}", m.id)),
            _ => (text, label, key),
        };
        let need = Rc::new(need);
        let lacking = self.project.read(cx).lacking.clone();
        Some(
            div()
                .flex_none()
                .px(px(14.))
                .py(px(6.))
                .flex()
                .items_center()
                .gap(px(8.))
                .bg(theme.accent.opacity(0.1))
                .text_size(px(13.))
                .child(div().flex_1().min_w(px(0.)).truncate().child(text))
                .child(button("need-quiet", "Do not suggest", false, cx).h(px(24.)).border_0().text_color(theme.muted).on_click(cx.listener(move |_, _, _, cx| {
                    let key = key.clone();
                    Settings::change(cx, |s| s.quiet.push(key));
                    cx.notify();
                })))
                .when(matches!(*need, Need::Language(..)) && lacking.len() > 1, |d| {
                    let names: Vec<String> = lacking.iter().map(|m| m.0.name.clone()).collect();
                    let tip = names.join(", ");
                    d.child(button("need-all", format!("Add all {} this project uses", names.len()), false, cx).h(px(24.)).tooltip(move |_, cx| tooltip(tip.clone().into(), cx)).on_click(cx.listener(move |this, _, window, cx| {
                        this.focus_code(window, cx);
                        this.add_languages("Every language of this project".into(), lacking.iter().map(|m| m.1.clone()).collect(), cx);
                    })))
                })
                .child(button("need", label, true, cx).h(px(24.)).on_click(cx.listener(move |this, _, window, cx| {
                    // The bar goes away with its button, and typing goes on in the file.
                    if let Some(focus) = this.active_tab().map(|t| t.focus(cx)) {
                        window.focus(&focus, cx);
                    }
                    match &*need {
                    Need::Program(program, _) => this.install_tool(program.clone(), None, window, cx),
                    Need::Plugin(path, _) => this.add_plugin(path.clone(), cx),
                    Need::Language(manifest, dir) => this.add_language(manifest.name.clone(), dir.clone(), cx),
                    }
                }))),
        )
    }

    pub fn add_plugin(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        match phoenix_core::plugin::add(&path) {
            Ok(m) => {
                self.plugins.update(cx, |p, cx| p.reload(cx));
                self.show_toast(format!("{} is on. Settings > Plugins has it.", m.name), false, cx);
            }
            Err(error) => self.show_toast(format!("{error:#}"), true, cx),
        }
    }

    // ---------------------------------------------------------------- git, quietly

    /// Says after the line at the caret who changed it. Asked once the caret rests, one line at a time, so large
    /// files and long histories cost nothing while typing.
    pub(super) fn whisper(&mut self, editor: &Entity<Editor>, cx: &mut Context<Self>) {
        if !crate::plugins::has("line-blame", cx) {
            return;
        }
        let e = editor.read(cx);
        let line = e.position(cx).line;
        if e.whisper.as_ref().is_some_and(|w| w.0 == line) {
            return;
        }
        let (Some(repo), Some(path)) = (self.project.read(cx).repo.clone(), e.buffer.read(cx).path.clone()) else { return };
        if e.buffer.read(cx).len() > 2 << 20 || e.buffer.read(cx).line(line as usize).trim().is_empty() {
            return;
        }
        let editor = editor.clone();
        self.whispering = cx.spawn(async move |_, cx| {
            cx.background_executor().timer(Duration::from_millis(400)).await;
            let (text, version) = editor.read_with(cx, |e, cx| { let b = e.buffer.read(cx); (b.text().to_string(), b.version) });
            let work = cx.background_executor().spawn(async move { repo.blame_one(&path, &text, line) });
            let Ok(found) = work.await else { return };
            editor.update(cx, |e, cx| {
                if e.buffer.read(cx).version == version && e.position(cx).line == line {
                    e.whisper = Some((line, match found { Some(b) => format!("{}, {} · {}", b.author, b.when, b.subject.chars().take(90).collect::<String>()), None => String::new() }));
                    cx.notify();
                }
            });
        });
    }

    /// Asks the server for news every quarter of an hour, so that what waits there is seen. Changes no file.
    pub(super) fn fetch_sometimes(&mut self, cx: &mut Context<Self>) {
        self.fetching = Task::ready(());
        if !crate::plugins::has("auto-fetch", cx) {
            return;
        }
        self.fetching = cx.spawn(async move |this, cx| {
            loop {
                let Ok(Some(repo)) = this.update(cx, |w, cx| { let repo = w.project.read(cx).repo.clone()?; Some(repo.with(w.begin("Fetching", cx))) }) else { return };
                let result = cx.background_executor().spawn(async move { repo.fetch_quietly() }).await;
                match result {
                    Ok(()) => { let _ = this.update(cx, |w, cx| w.project.update(cx, |p, cx| p.refresh_git(cx))); }
                    Err(error) => log::info!("fetching: {error:#}"),
                }
                cx.background_executor().timer(Duration::from_secs(900)).await;
            }
        });
    }

    pub fn add_language(&mut self, name: String, dir: PathBuf, cx: &mut Context<Self>) {
        self.add_languages(name, vec![dir], cx);
    }

    pub fn add_languages(&mut self, name: String, dirs: Vec<PathBuf>, cx: &mut Context<Self>) {
        let packs = self.project.read(cx).packs.clone();
        let going = self.begin(&format!("Adding {name}"), cx);
        let work = cx.background_executor().spawn(async move {
            let _going = going;
            dirs.iter().try_for_each(|dir| packs.install_from(dir))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => {
                    this.project.update(cx, |p, cx| p.packs_changed(cx));
                    this.show_toast(format!("{name} is ready"), false, cx);
                }
                Err(error) => this.show_toast(format!("{error:#}"), true, cx),
            });
        })
        .detach();
    }

    // ---------------------------------------------------------------- the state of the open file

    /// Errors, warnings and lint notes of a file in the corner above it, with a way through them.
    pub(super) fn file_state(&self, index: usize, editor: &Entity<Editor>, cx: &mut Context<Self>) -> Option<Div> {
        let theme = Theme::of(cx).clone();
        let buffer = editor.read(cx).buffer.clone();
        let (errors, warnings, notes) = buffer.read(cx).problem_counts();
        // Files without a language server can still have problems, found by plugins.
        let program = match buffer.read(cx).manifest.as_ref().and_then(|m| m.server.as_ref()) {
            Some(server) => server.command.clone(),
            None if errors + warnings + notes > 0 => String::new(),
            None => return None,
        };
        let project = self.project.read(cx);
        project.root.as_ref()?;
        let status = project.server_status.iter().find(|(name, _)| **name == program).map(|s| s.1.clone());
        let running = project.server_running(&buffer, cx);
        let base = div().absolute().top(px(6.)).right(px(18.)).h(px(24.)).px(px(4.)).flex().items_center().gap(px(2.)).rounded(px(7.)).bg(theme.editor.opacity(0.92)).text_size(px(12.));
        let part = |id: &'static str, glyph: &'static str, color: Hsla, n: usize, tip: String| {
            div().id((id, index)).flex().items_center().gap(px(3.)).px(px(4.)).h(px(20.)).rounded(px(5.)).cursor_pointer().hover(|s| s.bg(theme.hover)).tooltip(move |_, cx| tooltip(tip.clone().into(), cx)).child(small_icon(glyph, color).size(px(13.))).when(n > 0, |d| d.child(n.to_string()))
        };
        let plural = |n: usize, one: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") };
        if errors + warnings + notes == 0 {
            let (glyph, color, tip) = match status {
                Some(Status::Missing { .. }) => return None,
                Some(Status::Starting | Status::Working(_)) => ("more", theme.muted, format!("{program} is looking at this file")),
                _ if running => ("check", theme.added, "No problems found".to_string()),
                _ => ("moon", theme.faint, format!("Not checked: {program} starts at the first edit. Click to start it now.")),
            };
            let target = buffer.clone();
            return Some(base.child(part("file-ok", glyph, color, 0, tip).on_click(cx.listener(move |this, _, _, cx| {
                this.project.update(cx, |p, cx| p.session(&target, true, cx).is_some());
                cx.notify();
            }))));
        }
        let weak = cx.entity().downgrade();
        let open = || {
            let weak = weak.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                let _ = weak.update(cx, |this, cx| this.toggle_tool(Tool::Problems, window, cx));
            }
        };
        let step = |id: &'static str, glyph: &'static str, tip: &'static str, forward: bool, cx: &mut Context<Self>| {
            let editor = editor.clone();
            icon_button((id, index), glyph, tip, cx).size(px(20.)).on_click(cx.listener(move |_, _, window, cx| {
                let focus = editor.read(cx).focus.clone();
                window.focus(&focus, cx);
                editor.update(cx, |e, cx| e.jump_problem(forward, cx));
            }))
        };
        Some(
            base.when(errors > 0, |d| d.child(part("file-errors", "problems", theme.error, errors, plural(errors, "error")).on_click(open())))
                .when(warnings > 0, |d| d.child(part("file-warnings", "warning", theme.warning, warnings, plural(warnings, "warning")).on_click(open())))
                .when(notes > 0, |d| d.child(part("file-notes", "bulb", theme.accent, notes, plural(notes, "lint note")).on_click(open())))
                .child(step("problem-up", "up", "Previous problem (Shift+F2)", false, cx))
                .child(step("problem-down", "down", "Next problem (F2)", true, cx)),
        )
    }

    // ---------------------------------------------------------------- updates

    pub(super) fn update_note(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let theme = Theme::of(cx).clone();
        let text = match Updates::of(cx) {
            // While it downloads, it is among the work in the background.
            Updates::None | Updates::Installing(_) => return None,
            Updates::Available(r) => format!("Phoenix {} is available", r.version),
            Updates::Ready(r) => format!("Restart to use Phoenix {}", r.version),
        };
        Some(div().id("update").flex_none().text_color(theme.accent).cursor_pointer().child(text).on_click(cx.listener(|this, _, window, cx| this.offer_update(window, cx))))
    }

    pub fn offer_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match Updates::of(cx) {
            Updates::Available(release) => {
                let own = phoenix_core::update::VERSION;
                // The first lines are for people; links to every change follow.
                let notes: Vec<&str> = release.notes.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("**Full") && !l.starts_with("For Apple silicon")).take(12).collect();
                let text = format!("You have {own}. The download is checked against GitHub's checksum before it replaces this copy. Unsaved work is saved first.{}{}", if notes.is_empty() { "" } else { "\n\n" }, notes.join("\n"));
                let page = release.page.clone();
                if phoenix_core::update::bundle().is_none() {
                    return self.confirm(&format!("Phoenix {}", release.version), "This copy cannot replace itself, because it does not run from the Applications folder. The release page has the download.", "Open the page", window, cx, move |_, _, cx| cx.open_url(&page));
                }
                self.confirm(&format!("Update to Phoenix {}?", release.version), &text, "Update", window, cx, move |_, window, cx| {
                    let work = updates::install(release.clone(), cx);
                    cx.spawn_in(window, async move |this, cx| {
                        let result = work.await;
                        let _ = this.update_in(cx, |w, window, cx| match result {
                            Ok(()) => w.offer_update(window, cx),
                            Err(error) => w.show_toast(format!("Not updated: {error}"), true, cx),
                        });
                    })
                    .detach();
                });
            }
            Updates::Ready(release) => self.confirm(&format!("Phoenix {} is in place", release.version), "It is used from the next start. Your windows and files come back.", "Restart now", window, cx, |w, _, cx| {
                w.save_everything(cx);
                w.save_session(cx);
                // Long enough for the formatter that may still be tidying a file.
                cx.spawn(async move |_, cx| {
                    cx.background_executor().timer(Duration::from_millis(1700)).await;
                    cx.update(updates::restart);
                })
                .detach();
            }),
            _ => {}
        }
    }

    pub fn check_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_toast("Looking for a newer version…".into(), false, cx);
        let work = updates::look(cx);
        let going = self.begin("Looking for a newer version", cx);
        cx.spawn_in(window, async move |this, cx| {
            let (text, wrong) = work.await;
            drop(going);
            let _ = this.update_in(cx, |w, window, cx| {
                w.show_toast(text, wrong, cx);
                if !wrong && matches!(Updates::of(cx), Updates::Available(_)) {
                    w.toast = None;
                    w.offer_update(window, cx);
                }
            });
        })
        .detach();
    }
}
