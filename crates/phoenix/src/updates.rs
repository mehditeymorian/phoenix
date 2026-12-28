//! Telling the user about a newer Phoenix, and putting it in place when asked.
use gpui::*;
use phoenix_core::update::{self, Release};

#[derive(Clone, PartialEq)]
pub enum Updates {
    None,
    Available(Release),
    Installing(Release),
    /// In place; the next start uses it.
    Ready(Release),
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
}

/// Looks once a day while the app runs, if the settings allow it. A failure is only logged: nobody asked.
pub fn watch(cx: &mut App) {
    cx.spawn(async move |cx| {
        loop {
            let wanted = cx.update(|cx| crate::settings::Settings::of(cx).check_updates && Updates::of(cx) == Updates::None);
            if wanted && update::is_due() {
                let found = cx.background_executor().spawn(async { update::latest() }).await;
                update::checked();
                match found {
                    Ok(release) if update::is_newer(&release) => cx.update(|cx| Updates::Available(release).set(cx)),
                    Ok(_) => {}
                    Err(error) => log::info!("looking for updates: {error:#}"),
                }
            }
            cx.background_executor().timer(std::time::Duration::from_secs(3600)).await;
        }
    })
    .detach();
}

/// Because the user asked. Gives what to tell them, and whether it went wrong.
pub fn look(cx: &mut App) -> Task<(String, bool)> {
    cx.spawn(async move |cx| {
        let found = cx.background_executor().spawn(async { update::latest() }).await;
        update::checked();
        match found {
            Ok(release) if update::is_newer(&release) => {
                let text = format!("Phoenix {} is available", release.version);
                cx.update(|cx| if !matches!(Updates::of(cx), Updates::Installing(_) | Updates::Ready(_)) { Updates::Available(release).set(cx) });
                (text, false)
            }
            Ok(_) => (format!("Phoenix {} is the newest version", update::VERSION), false),
            Err(error) => (format!("{error:#}"), true),
        }
    })
}

pub fn install(release: Release, cx: &mut App) -> Task<Result<(), String>> {
    let Some(app) = update::bundle() else {
        return Task::ready(Err("This copy cannot replace itself. Move Phoenix to Applications and open it from there.".into()));
    };
    Updates::Installing(release.clone()).set(cx);
    cx.spawn(async move |cx| {
        let wanted = release.clone();
        let result = cx.background_executor().spawn(async move { update::install(&wanted, &app) }).await;
        cx.update(|cx| match result {
            Ok(()) => {
                Updates::Ready(release).set(cx);
                Ok(())
            }
            Err(error) => {
                Updates::Available(release).set(cx);
                Err(format!("{error:#}"))
            }
        })
    })
}

/// Opens the new version once this one is gone.
pub fn restart(cx: &mut App) {
    if let Some(app) = update::bundle() {
        let wait = format!("while kill -0 {} 2>/dev/null; do sleep 0.1; done; open \"$0\"", std::process::id());
        let _ = std::process::Command::new("/bin/sh").arg("-c").arg(wait).arg(app).spawn();
    }
    cx.quit();
}
