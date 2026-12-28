//! Settings live in one small TOML file. The settings window edits the same file people can edit by hand.
use gpui::{App, Global};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// `system`, `light` or `dark`.
    pub theme: String,
    /// The themes used while the system, or the setting above, is light or dark.
    pub light_theme: String,
    pub dark_theme: String,
    pub font_size: f32,
    pub line_height: f32,
    pub format_on_save: bool,
    /// Seconds without typing after which changes are saved. 0 waits for you to leave the file or the app.
    pub autosave_seconds: u64,
    /// Asks GitHub once a day whether there is a newer Phoenix.
    pub check_updates: bool,
    /// Suggestions the user waved away, such as `language .proto` or `program gopls`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub quiet: Vec<String>,
    pub inlay_hints: bool,
    /// `on-demand` starts a language server at the first edit or semantic request, `always` when a file
    /// opens, `off` never.
    pub language_servers: String,
    /// Minutes without use before a language server is stopped.
    pub idle_minutes: u64,
    /// Named arrangements of tool windows.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub layouts: std::collections::BTreeMap<String, crate::workspace::layout::Tools>,
    /// The agent the panel starts with.
    pub agent: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<CustomAgent>,
}

/// Any program that speaks the Agent Client Protocol.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomAgent {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "system".into(),
            light_theme: crate::theme::LIGHT.into(),
            dark_theme: crate::theme::DARK.into(),
            font_size: 13.0,
            line_height: 1.6,
            format_on_save: true,
            autosave_seconds: 5,
            check_updates: true,
            quiet: Vec::new(),
            inlay_hints: true,
            language_servers: "on-demand".into(),
            idle_minutes: 10,
            layouts: Default::default(),
            agent: String::new(),
            agents: Vec::new(),
        }
    }
}

impl Global for Settings {}

impl Settings {
    pub fn path() -> PathBuf {
        phoenix_core::paths::config_dir().join("settings.toml")
    }

    pub fn load() -> Self {
        let Ok(text) = std::fs::read_to_string(Self::path()) else { return Self::default() };
        toml::from_str(&text).unwrap_or_else(|error| {
            log::warn!("settings.toml: {error}");
            Self::default()
        })
    }

    pub fn of(cx: &App) -> &Settings {
        cx.global::<Settings>()
    }

    pub fn change(cx: &mut App, change: impl FnOnce(&mut Settings)) {
        let mut settings = cx.global::<Settings>().clone();
        change(&mut settings);
        let text = toml::to_string_pretty(&settings).unwrap_or_default();
        let path = Self::path();
        let _ = std::fs::create_dir_all(path.parent().unwrap());
        if let Err(error) = std::fs::write(path, text) {
            log::error!("saving settings: {error}");
        }
        cx.set_global(settings);
    }
}

/// Applies the theme the settings ask for, everywhere.
pub fn apply_theme(window: &gpui::Window, cx: &mut App) {
    let theme = crate::theme::Theme::pick(Settings::of(cx), window.appearance());
    cx.set_global(theme);
    cx.refresh_windows();
}

/// Recently opened projects, newest first.
pub fn recent_projects() -> Vec<PathBuf> {
    let text = std::fs::read_to_string(phoenix_core::paths::config_dir().join("recent")).unwrap_or_default();
    text.lines().map(PathBuf::from).filter(|p| p.is_dir()).collect()
}

pub fn remember_project(root: &std::path::Path) {
    let mut list = recent_projects();
    list.retain(|p| p != root);
    list.insert(0, root.to_path_buf());
    list.truncate(20);
    let text: Vec<String> = list.iter().map(|p| p.to_string_lossy().to_string()).collect();
    let _ = std::fs::create_dir_all(phoenix_core::paths::config_dir());
    let _ = std::fs::write(phoenix_core::paths::config_dir().join("recent"), text.join("\n"));
}
