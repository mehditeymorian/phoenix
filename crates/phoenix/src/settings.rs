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
    /// A version the user does not want to hear about again.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub skipped_update: String,
    /// The set of shortcuts to start from: `Phoenix` or `VS Code`.
    pub keymap: String,
    /// Suggestions the user waved away, such as `language .proto` or `program gopls`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub quiet: Vec<String>,
    pub inlay_hints: bool,
    /// Shows numbers beside tools while Command, or Control elsewhere, is held.
    pub hold_hints: bool,
    /// Opens the list of completions while you type. Off, it waits for its shortcut.
    pub complete_while_typing: bool,
    /// Shows how a line could go on, in grey. Learned from the project's own code, on this computer.
    pub inline_suggestions: bool,
    /// `on-demand` starts a language server at the first edit or semantic request, `always` when a file
    /// opens, `off` never.
    pub language_servers: String,
    /// Minutes without use before a language server is stopped.
    pub idle_minutes: u64,
    /// Where another project opens: `tabs` of one window, or `windows`.
    pub projects_in: String,
    /// Named arrangements of tool windows.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub layouts: std::collections::BTreeMap<String, crate::workspace::layout::Tools>,
    /// Colours for brackets by depth, such as `#d08770`, when Bracket Colours is on. Empty for the theme's.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rainbow: Vec<String>,
    /// Shortcuts of the user's own, by the name Find Command shows. An empty list takes the shortcut away.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub keys: std::collections::BTreeMap<String, Vec<String>>,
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
            skipped_update: String::new(),
            keymap: "Phoenix".into(),
            quiet: Vec::new(),
            inlay_hints: true,
            hold_hints: true,
            complete_while_typing: true,
            inline_suggestions: true,
            language_servers: "on-demand".into(),
            idle_minutes: 10,
            projects_in: "tabs".into(),
            layouts: Default::default(),
            keys: Default::default(),
            rainbow: Vec::new(),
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
        let mut settings: Self = toml::from_str(&text).unwrap_or_else(|error| {
            log::warn!("settings.toml: {error}");
            Self::default()
        });
        settings.keys = std::mem::take(&mut settings.keys).into_iter().map(|(name, keys)| (crate::keymap::current_name(&name).to_string(), keys)).collect();
        if settings.keymap != "VS Code" {
            settings.keymap = "Phoenix".into();
        }
        settings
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
        let old = cx.global::<Settings>();
        let rebind = old.keymap != settings.keymap || old.keys != settings.keys;
        cx.set_global(settings);
        if rebind {
            crate::keymap::bind(cx);
        }
    }
}

/// Applies the theme the settings ask for, everywhere.
pub fn apply_theme(window: &gpui::Window, cx: &mut App) {
    let theme = crate::theme::Theme::pick(Settings::of(cx), window.appearance());
    cx.set_global(theme);
    cx.refresh_windows();
}

/// A project Phoenix has opened before.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Known {
    pub path: PathBuf,
    /// Seconds since 1970.
    #[serde(default)]
    pub opened: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct KnownFile {
    #[serde(default)]
    project: Vec<Known>,
}

fn projects_file() -> PathBuf {
    phoenix_core::paths::config_dir().join("projects.toml")
}

/// Every project opened before: pinned ones first, then the latest.
pub fn known_projects() -> Vec<Known> {
    let mut list = match std::fs::read_to_string(projects_file()) {
        Ok(text) => toml::from_str::<KnownFile>(&text).unwrap_or_default().project,
        // Before 0.5 there was only a list of paths, the latest first.
        Err(_) => {
            let old = std::fs::read_to_string(phoenix_core::paths::config_dir().join("recent")).unwrap_or_default();
            let count = old.lines().count() as u64;
            old.lines().enumerate().map(|(i, p)| Known { path: p.into(), opened: count - i as u64, pinned: false }).collect()
        }
    };
    list.sort_by_key(|k| (!k.pinned, std::cmp::Reverse(k.opened)));
    list
}

pub fn change_projects(change: impl FnOnce(&mut Vec<Known>)) {
    let mut list = known_projects();
    change(&mut list);
    let _ = std::fs::create_dir_all(phoenix_core::paths::config_dir());
    let _ = std::fs::write(projects_file(), toml::to_string_pretty(&KnownFile { project: list }).unwrap_or_default());
}

/// Projects that are still there, the latest first.
pub fn recent_projects() -> Vec<PathBuf> {
    let mut list = known_projects();
    list.sort_by_key(|k| std::cmp::Reverse(k.opened));
    list.into_iter().map(|k| k.path).filter(|p| p.is_dir()).collect()
}

pub fn remember_project(root: &std::path::Path) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    change_projects(|list| {
        match list.iter_mut().find(|k| k.path == root) {
            Some(known) => known.opened = now,
            None => list.push(Known { path: root.to_path_buf(), opened: now, pinned: false }),
        }
        // Long lists only get in the way; pinned ones stay whatever their age.
        let mut unpinned = 0;
        list.sort_by_key(|k| std::cmp::Reverse(k.opened));
        list.retain(|k| k.pinned || { unpinned += 1; unpinned <= 60 });
    });
}
