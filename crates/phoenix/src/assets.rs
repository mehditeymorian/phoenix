//! Icons and fonts compiled into the binary.
use gpui::{App, AssetSource, Result, SharedString};
use std::borrow::Cow;

pub struct Assets;

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        const ICONS: &[(&str, &[u8])] = &[$((concat!("icons/", $name, ".svg"), include_bytes!(concat!("../assets/icons/", $name, ".svg")))),*];
    };
}
icons!(
    "agent",
    "bookmark",
    "branch",
    "bug",
    "bulb",
    "check",
    "close",
    "collapse",
    "column",
    "commit",
    "compare",
    "database",
    "down",
    "file",
    "filter",
    "folder",
    "gauge",
    "history",
    "info",
    "key",
    "keyboard",
    "locate",
    "mark-a",
    "mark-b",
    "merge",
    "minus",
    "moon",
    "more",
    "mute",
    "package",
    "palette",
    "pause",
    "pin",
    "play",
    "play-fill",
    "plus",
    "problems",
    "pull",
    "push",
    "refresh",
    "resume",
    "right",
    "rollback",
    "search",
    "send",
    "settings",
    "split",
    "stash",
    "step-into",
    "step-out",
    "step-over",
    "stop",
    "structure",
    "table",
    "take-left",
    "take-right",
    "terminal",
    "up",
    "view",
    "wand",
    "warning",
);

pub fn has_icon(name: &str) -> bool {
    ICONS.iter().any(|(path, _)| path.strip_prefix("icons/").and_then(|p| p.strip_suffix(".svg")) == Some(name))
}

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(ICONS.iter().find(|(name, _)| *name == path).map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

pub const UI_FONT: &str = "Inter";
pub const CODE_FONT: &str = "JetBrains Mono";

pub fn load_fonts(cx: &App) {
    let fonts: Vec<Cow<'static, [u8]>> = vec![
        include_bytes!("../assets/fonts/Inter-Regular.ttf").as_slice().into(),
        include_bytes!("../assets/fonts/Inter-Medium.ttf").as_slice().into(),
        include_bytes!("../assets/fonts/Inter-SemiBold.ttf").as_slice().into(),
        include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf").as_slice().into(),
        include_bytes!("../assets/fonts/JetBrainsMono-Bold.ttf").as_slice().into(),
        include_bytes!("../assets/fonts/JetBrainsMono-Italic.ttf").as_slice().into(),
    ];
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        log::error!("fonts: {error:#}");
    }
}
