//! Looking for a newer Phoenix, putting it in place when asked, and the window that tells about it.
//!
//! The window opens by itself when something new is out, and from Check for Updates. It is the only place that asks.
use crate::settings::Settings;
use crate::shell;
use crate::theme::Theme;
use crate::ui::*;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use phoenix_core::progress::Progress;
use phoenix_core::update::{self, Release};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone)]
pub enum Updates {
    None,
    Available(Release),
    Installing(Release, Progress),
    /// In place at this path; the next start uses it.
    Ready(Release, PathBuf),
}

impl Global for Updates {}

impl Updates {
    pub fn of(cx: &App) -> Updates {
        cx.try_global::<Updates>().cloned().unwrap_or(Updates::None)
    }

    fn set(self, cx: &mut App) {
        cx.set_global(self);
        cx.refresh_windows();
    }

    /// Nothing is on its way or in place yet.
    fn is_open(&self) -> bool {
        matches!(self, Updates::None | Updates::Available(_))
    }

    fn release(&self) -> Option<&Release> {
        match self {
            Updates::None => None,
            Updates::Available(r) | Updates::Installing(r, _) | Updates::Ready(r, _) => Some(r),
        }
    }
}

/// Looks once a day while the app runs, if the settings allow it. A failure is only logged: nobody asked.
pub fn watch(cx: &mut App) {
    cx.spawn(async move |cx| {
        loop {
            let wanted = cx.update(|cx| Settings::of(cx).check_updates && Updates::of(cx).is_open());
            if wanted && update::is_due() {
                let found = cx.background_executor().spawn(async { update::latest() }).await;
                update::checked();
                match found {
                    Ok(release) if update::is_newer(&release) => cx.update(|cx| {
                        if Settings::of(cx).skipped_update != release.version && Updates::of(cx).is_open() {
                            Updates::Available(release).set(cx);
                            show(Said::Offer, false, cx);
                        }
                    }),
                    Ok(_) => {}
                    Err(error) => log::info!("looking for updates: {error:#}"),
                }
            }
            cx.background_executor().timer(Duration::from_secs(3600)).await;
        }
    })
    .detach();
}

/// Because the user asked, so a version they skipped is offered again.
pub fn look(cx: &mut App) {
    if !Updates::of(cx).is_open() {
        return show(Said::Offer, true, cx);
    }
    show(Said::Looking, true, cx);
    cx.spawn(async move |cx| {
        let found = cx.background_executor().spawn(async { update::latest() }).await;
        update::checked();
        cx.update(|cx| {
            if !Updates::of(cx).is_open() {
                return;
            }
            let said = match found {
                Ok(release) if update::is_newer(&release) => {
                    Updates::Available(release).set(cx);
                    Said::Offer
                }
                Ok(_) => {
                    Updates::None.set(cx);
                    Said::Offer
                }
                Err(error) => {
                    log::info!("looking for updates: {error:#}");
                    Updates::None.set(cx);
                    Said::Wrong(format!("{error:#}"))
                }
            };
            say(said, cx);
        });
    })
    .detach();
}

/// The window as it is, from the note in the status bar.
pub fn open(cx: &mut App) {
    show(Said::Offer, true, cx);
}

fn install(release: Release, cx: &mut App) {
    let Some(app) = update::bundle() else { return };
    let progress = Progress::new("Downloading");
    Updates::Installing(release.clone(), progress.clone()).set(cx);
    say(Said::Offer, cx);
    cx.spawn(async move |cx| {
        let (wanted, place, told) = (release.clone(), app.clone(), progress.clone());
        let work = cx.background_executor().spawn(async move { update::install(&wanted, &place, &told) });
        let ticks = cx.spawn(async move |cx| {
            let mut shown = progress.told();
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                let now = progress.told();
                if now != shown {
                    shown = now;
                    cx.update(|cx| cx.refresh_windows());
                }
            }
        });
        let result = work.await;
        drop(ticks);
        cx.update(|cx| match result {
            Ok(()) => Updates::Ready(release, app).set(cx),
            Err(error) => {
                log::warn!("updating: {error:#}");
                Updates::Available(release).set(cx);
                // Also when the window was closed meanwhile: they asked for it and did not get it.
                show(Said::Wrong(format!("{error:#}")), true, cx);
            }
        })
    })
    .detach();
}

fn workspaces(cx: &App) -> Vec<Entity<crate::workspace::Workspace>> {
    shell::shells(cx).iter().filter_map(|s| s.read(cx).ok()).flat_map(|s| s.rooms.iter().filter_map(|r| r.workspace.clone())).collect()
}

/// Saves what is open everywhere, then opens the new version once this one is gone.
fn restart(cx: &mut App) {
    let Updates::Ready(_, app) = Updates::of(cx) else { return };
    for workspace in workspaces(cx) {
        workspace.update(cx, |w, cx| {
            w.save_everything(cx);
            w.save_session(cx);
        });
    }
    cx.spawn(async move |cx| {
        // Long enough for the formatter that may still be tidying a file.
        cx.background_executor().timer(Duration::from_millis(1700)).await;
        cx.update(|cx| {
            let wait = format!("while kill -0 {} 2>/dev/null; do sleep 0.1; done; open \"$0\"", std::process::id());
            if let Err(error) = std::process::Command::new("/bin/sh").arg("-c").arg(wait).arg(app).spawn() {
                log::error!("opening the new version: {error}");
            }
            cx.quit();
        });
    })
    .detach();
}

// -------------------------------------------------------------------- the window

/// What the window adds to the state of the update itself.
#[derive(Clone, PartialEq)]
enum Said {
    Offer,
    Looking,
    Wrong(String),
    Restarting,
}

struct UpdateWindow {
    said: Said,
    focus: FocusHandle,
}

const WIDTH: f32 = 540.;
const ICON: f32 = 60.;

/// What the release says to people. The requirements and the link to every change are for the page.
fn notes(release: &Release) -> String {
    release.notes.lines().filter(|l| !l.starts_with("**Full Changelog") && !l.starts_with("For Apple silicon")).collect::<Vec<_>>().join("\n").trim().to_string()
}

fn height(said: &Said, cx: &App) -> f32 {
    let long = *said != Said::Looking && Updates::of(cx).release().is_some_and(|r| !notes(r).is_empty());
    if long { 430. } else { 168. }
}

fn existing(cx: &App) -> Option<WindowHandle<UpdateWindow>> {
    cx.windows().into_iter().find_map(|w| w.downcast::<UpdateWindow>())
}

/// Changes what an open window says.
fn say(said: Said, cx: &mut App) {
    if let Some(open) = existing(cx) {
        let tall = height(&said, cx);
        let _ = open.update(cx, |this, window, cx| {
            this.said = said;
            window.resize(size(px(WIDTH), px(tall)));
            cx.notify();
        });
    }
}

/// `asked`: the user wants it now. By itself the window comes to the front but leaves the keyboard where it is,
/// so that a Return meant for the code does not start an update.
fn show(said: Said, asked: bool, cx: &mut App) {
    if let Some(open) = existing(cx) {
        say(said, cx);
        if asked {
            let _ = open.update(cx, |_, window, _| window.activate_window());
        }
        return;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(WIDTH), px(height(&said, cx))), cx))),
        titlebar: Some(TitlebarOptions { title: Some("Phoenix Update".into()), appears_transparent: true, traffic_light_position: Some(point(px(13.), px(13.))) }),
        focus: asked,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    };
    let opened = cx.open_window(options, move |window, cx| {
        cx.new(|cx| {
            cx.observe_window_appearance(window, |_, window, cx| crate::settings::apply_theme(window, cx)).detach();
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            UpdateWindow { said, focus }
        })
    });
    cx.spawn(async move |_| if let Err(error) = opened.await { log::error!("update window: {error:#}") }).detach();
}

type Act = fn(&mut UpdateWindow, &mut Window, &mut Context<UpdateWindow>);

impl UpdateWindow {
    fn close(&mut self, window: &mut Window, _: &mut Context<Self>) {
        window.remove_window();
    }

    fn skip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Updates::Available(release) = Updates::of(cx) {
            Settings::change(cx, |s| s.skipped_update = release.version);
            Updates::None.set(cx);
        }
        window.remove_window();
    }

    fn page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(release) = Updates::of(cx).release() {
            cx.open_url(&release.page);
        }
        window.remove_window();
    }

    fn install(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if let Updates::Available(release) = Updates::of(cx) {
            cx.defer(move |cx| install(release, cx));
        }
    }

    fn again(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        cx.defer(look);
    }

    fn restart(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.said != Said::Restarting {
            self.said = Said::Restarting;
            cx.notify();
            cx.defer(restart);
        }
    }

    /// Its title, the line below it, and its buttons with the one for Return last.
    fn content(&self, cx: &App) -> (String, String, Vec<(&'static str, Act)>) {
        let own = update::VERSION;
        let movable = update::bundle().is_some();
        match (&self.said, Updates::of(cx)) {
            (Said::Looking, _) => ("Looking for a newer version…".into(), format!("You have Phoenix {own}."), vec![("Cancel", Self::close)]),
            (Said::Restarting, _) => ("Restarting Phoenix…".into(), "Your work is being saved.".into(), vec![]),
            (Said::Wrong(why), Updates::Available(r)) => {
                (format!("Phoenix {} was not installed", r.version), format!("{} You still have {own}.", sentence(why)), vec![("Open the Page", Self::page), ("Try Again", Self::install)])
            }
            (Said::Wrong(why), Updates::None) => ("Could not look for updates".into(), sentence(why), vec![("Close", Self::close), ("Try Again", Self::again)]),
            (_, Updates::None) => ("Phoenix is up to date".into(), format!("{own} is the newest version."), vec![("OK", Self::close)]),
            (_, Updates::Available(r)) if movable => {
                let size = if r.size > 0 { format!(" The download is {} MB.", update::megabytes(r.size)) } else { String::new() };
                (format!("Phoenix {} is available", r.version), format!("You have {own}.{size}"), vec![("Skip This Version", Self::skip), ("Later", Self::close), ("Install Update", Self::install)])
            }
            (_, Updates::Available(r)) => (
                format!("Phoenix {} is available", r.version),
                format!("You have {own}. This copy does not run from the Applications folder, so it cannot replace itself."),
                vec![("Skip This Version", Self::skip), ("Later", Self::close), ("Open the Page", Self::page)],
            ),
            (_, Updates::Installing(r, progress)) => (format!("Updating to Phoenix {}", r.version), progress.told().detail, vec![("Hide", Self::close)]),
            (_, Updates::Ready(r, _)) => {
                let busy: usize = workspaces(cx).iter().map(|w| w.read(cx).running(cx)).sum();
                let text = match busy {
                    0 => "Restart to use it. Your windows and files come back.".to_string(),
                    1 => "Restart to use it. Your windows and files come back, but a program that is still running would stop.".to_string(),
                    n => format!("Restart to use it. Your windows and files come back, but {n} programs that are still running would stop."),
                };
                (format!("Phoenix {} is in place", r.version), text, vec![("Later", Self::close), ("Restart Now", Self::restart)])
            }
        }
    }
}

/// An error the way a window says it.
fn sentence(error: &str) -> String {
    let mut letters = error.trim_end_matches('.').chars();
    letters.next().map(|first| first.to_uppercase().collect::<String>() + letters.as_str() + ".").unwrap_or_default()
}

/// The app's own icon, drawn from its two feathers.
fn mark() -> Div {
    let feather = |name: &'static str, color: u32| svg().absolute().inset_0().size_full().path(format!("icons/{name}.svg")).text_color(rgb(color));
    div()
        .size(px(ICON))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(ICON * 0.23))
        .bg(linear_gradient(180., linear_color_stop(rgb(0x2A2321), 0.), linear_color_stop(rgb(0x151110), 1.)))
        .child(div().relative().size(px(ICON * 0.62)).child(feather("mark-a", 0xFF6A2B)).child(feather("mark-b", 0xF0401F)))
}

impl Render for UpdateWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let (title, text, buttons) = self.content(cx);
        let state = Updates::of(cx);
        let notes = state.release().filter(|_| self.said != Said::Looking).map(notes).filter(|n| !n.is_empty());
        let share = match &state {
            Updates::Installing(_, progress) => Some(progress.told().share),
            _ => None,
        };
        let main = buttons.last().map(|b| b.1);
        let last = buttons.len().saturating_sub(1);
        let mut row = Vec::new();
        for (i, (label, act)) in buttons.into_iter().enumerate() {
            let skip = label == "Skip This Version";
            // Going away needs no colour.
            let main = i == last && !matches!(label, "Cancel" | "Hide");
            row.push(button(label, label, main, cx).on_click(cx.listener(move |this, _, window, cx| act(this, window, cx))).into_any_element());
            if skip {
                row.push(div().flex_1().into_any_element());
            }
        }
        div()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                match key.key.as_str() {
                    "enter" if !event.is_held && !key.modifiers.modified() => if let Some(act) = main { act(this, window, cx) },
                    "escape" => this.close(window, cx),
                    "w" if key.modifiers.secondary(cx) => this.close(window, cx),
                    _ => {}
                }
            }))
            .flex()
            .flex_col()
            .bg(theme.popup)
            .font_family(crate::assets::UI_FONT)
            .text_color(theme.text)
            .text_size(px(13.))
            .px(px(22.))
            // The window's own buttons are above.
            .pt(px(40.))
            .pb(px(18.))
            .gap(px(16.))
            .child(
                div().flex_none().flex().gap(px(16.)).child(mark()).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .justify_center()
                        .gap(px(4.))
                        .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child(title))
                        .when_some(share, |d, share| {
                            d.child(
                                div().mt(px(4.)).w_full().h(px(5.)).rounded_full().overflow_hidden().bg(theme.faint.opacity(0.3)).child(div().h_full().rounded_full().bg(theme.accent).w(relative(share.unwrap_or(1.)))),
                            )
                        })
                        .child(div().text_color(if matches!(self.said, Said::Wrong(_)) { theme.error } else { theme.muted }).child(text)),
                ),
            )
            .children(notes.map(|notes| {
                div()
                    .id("notes")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.editor)
                    .px(px(14.))
                    .py(px(12.))
                    .child(crate::markdown::render(&notes, cx))
            }))
            .child(div().flex_none().h(px(28.)).flex().justify_end().gap(px(8.)).children(row))
    }
}

#[cfg(test)]
mod tests {
    use super::{Release, notes, sentence};

    #[test]
    fn notes_are_for_people() {
        let text = "- One window\n- Two\n\nFor Apple silicon Macs, macOS 13 or later.\n\n**Full Changelog**: https://example.com";
        let mut release = Release::default();
        release.notes = text.into();
        assert_eq!(notes(&release), "- One window\n- Two");
        assert_eq!(sentence("the download is damaged"), "The download is damaged.");
    }
}
