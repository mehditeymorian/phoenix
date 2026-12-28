//! Colours. Built-in themes, themes from files, and the import of themes made for other editors.
use gpui::{App, Global, Hsla, Rgba, WindowAppearance, rgb, rgba};
use anyhow::{Context as _, Result};
use phoenix_core::{git::ChangeKind, lsp::Severity, pack::Style, syntax::SymbolKind};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Clone)]
pub struct Theme {
    pub name: String,
    pub dark: bool,
    /// Behind the panels.
    pub frame: Hsla,
    pub panel: Hsla,
    pub editor: Hsla,
    pub popup: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub faint: Hsla,
    pub border: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    pub accent: Hsla,
    pub on_accent: Hsla,
    pub selection: Hsla,
    pub caret_row: Hsla,
    pub occurrence: Hsla,
    pub guide: Hsla,
    pub error: Hsla,
    pub warning: Hsla,
    pub added: Hsla,
    pub changed: Hsla,
    pub removed: Hsla,
    pub added_bg: Hsla,
    pub removed_bg: Hsla,
    pub paused_bg: Hsla,
    pub shadow: Hsla,
    code: [Hsla; 24],
    pub ansi: [Hsla; 16],
}

impl Global for Theme {}

fn c(hex: u32) -> Hsla {
    let color: Rgba = rgb(hex);
    color.into()
}
fn a(hex: u32) -> Hsla {
    let color: Rgba = rgba(hex);
    color.into()
}

impl Theme {
    pub fn light() -> Self {
        Self {
            name: LIGHT.into(),
            dark: false,
            frame: c(0xe7ebec),
            panel: c(0xfafbfb),
            editor: c(0xffffff),
            popup: c(0xffffff),
            text: c(0x1c1f21),
            muted: c(0x646b70),
            faint: c(0x9ba2a7),
            border: c(0xdce1e3),
            hover: a(0x1c1f2110),
            selected: c(0xd3ebed),
            accent: c(0x08808a),
            on_accent: c(0xffffff),
            selection: c(0xb9e0e4),
            caret_row: c(0xf3f8f9),
            occurrence: c(0xe3e9ec),
            guide: c(0xe8eced),
            error: c(0xd13d42),
            warning: c(0xb97a07),
            added: c(0x4a9a58),
            changed: c(0x4a86d0),
            removed: c(0x98a0a5),
            added_bg: c(0xe2f3e4),
            removed_bg: c(0xf8e4e4),
            paused_bg: c(0xfdf0cd),
            shadow: a(0x10303824),
            code: palette([
                0x6b3fc0, 0x8a5b00, 0xb8481a, 0xb8481a, 0xb8481a, 0x80888d, 0x6b7f86, 0x1a60ad, 0x2b6cb0, 0x0a7a72, 0x3f647a, 0x1c1f21,
                0x1c1f21, 0x8a3f86, 0x4b5257, 0x5d656a, 0x6b3fc0, 0x0a7a72, 0xb8481a, 0x55606a, 0x6b3fc0, 0x08808a, 0x1c1f21, 0x1c1f21,
            ]),
            ansi: ansi([
                0x1c1f21, 0xc0353a, 0x2f8a3e, 0xa56b00, 0x2f62c4, 0x9338a8, 0x08808a, 0x6b7378, 0x8c9398, 0xdb5257, 0x47a457, 0xc08a1c, 0x4f82e0,
                0xb05cc4, 0x1fa0ab, 0x2b2f32,
            ]),
        }
    }

    pub fn dark() -> Self {
        Self {
            name: DARK.into(),
            dark: true,
            frame: c(0x141617),
            panel: c(0x1d2021),
            editor: c(0x1d2021),
            popup: c(0x272b2d),
            text: c(0xced3d6),
            muted: c(0x8b9398),
            faint: c(0x5b6368),
            border: c(0x2f3436),
            hover: a(0xffffff0f),
            selected: c(0x1f4549),
            accent: c(0x35b4bf),
            on_accent: c(0x06262a),
            selection: c(0x24535a),
            caret_row: c(0x25292b),
            occurrence: c(0x34393c),
            guide: c(0x2b3032),
            error: c(0xf0676c),
            warning: c(0xdfa94a),
            added: c(0x5fad6d),
            changed: c(0x5c97de),
            removed: c(0x747c81),
            added_bg: c(0x213629),
            removed_bg: c(0x412628),
            paused_bg: c(0x47401f),
            shadow: a(0x00000080),
            code: palette([
                0xb39cf2, 0xe2bc7f, 0xf0906c, 0xf0906c, 0xf0906c, 0x778087, 0x82949b, 0x74b9ee, 0x8dc3ea, 0x5cc9ba, 0xa7c3d1, 0xced3d6,
                0xced3d6, 0xdb9cd0, 0xa3abaf, 0x969ea3, 0xb39cf2, 0x5cc9ba, 0xf0906c, 0xa3afb7, 0xb39cf2, 0x35b4bf, 0xced3d6, 0xced3d6,
            ]),
            ansi: ansi([
                0x2b3032, 0xf0676c, 0x63b271, 0xdfb05c, 0x5c97de, 0xbd8ae0, 0x35b4bf, 0xced3d6, 0x6d757a, 0xff8a8e, 0x86c48e, 0xecc27a, 0x82b2ee,
                0xdc9fd2, 0x63ccd5, 0xf2f5f6,
            ]),
        }
    }

    pub fn of(cx: &App) -> &Theme {
        cx.global::<Theme>()
    }

    /// The theme the settings ask for, given how the system looks now.
    pub fn pick(settings: &crate::settings::Settings, appearance: WindowAppearance) -> Self {
        let dark = match settings.theme.as_str() {
            "light" => false,
            "dark" => true,
            _ => matches!(appearance, WindowAppearance::Dark | WindowAppearance::VibrantDark),
        };
        let name = if dark { &settings.dark_theme } else { &settings.light_theme };
        Self::named(name).unwrap_or_else(|| if dark { Self::dark() } else { Self::light() })
    }

    pub fn named(name: &str) -> Option<Self> {
        built_in().into_iter().find(|t| t.name == name).or_else(|| File::load(&path_of(name)).ok().map(|f| f.theme())).or_else(|| custom().into_iter().find(|t| t.name == name))
    }

    pub fn code(&self, style: Style) -> Hsla {
        self.code[style as usize]
    }

    pub fn severity(&self, severity: Severity) -> Hsla {
        match severity {
            Severity::Error => self.error,
            Severity::Warning => self.warning,
            Severity::Info => self.changed,
            Severity::Hint => self.faint,
        }
    }

    pub fn change(&self, kind: ChangeKind) -> Hsla {
        match kind {
            ChangeKind::Added => self.added,
            ChangeKind::Modified | ChangeKind::Renamed => self.changed,
            ChangeKind::Deleted => self.removed,
            ChangeKind::Untracked => if self.dark { c(0xd98a6a) } else { c(0xb0583a) },
            ChangeKind::Conflicted => self.error,
        }
    }

    pub fn symbol(&self, kind: SymbolKind) -> (Hsla, &'static str) {
        use SymbolKind::*;
        let (light, dark, letter) = match kind {
            Function => (0xb0583a, 0xe0906e, "f"),
            Method => (0xb0583a, 0xe0906e, "m"),
            Type => (0x2f7fc2, 0x5ca6e6, "T"),
            Interface => (0x3f9150, 0x6fbb7d, "I"),
            Struct => (0x2f7fc2, 0x5ca6e6, "S"),
            Enum => (0x7f58b8, 0xab8be0, "E"),
            Constant => (0x9d6a00, 0xd9a94a, "C"),
            Variable => (0x8a5ba0, 0xc08ed6, "v"),
            Field => (0x9d6a00, 0xd9a94a, "f"),
            Module => (0x5c666c, 0x98a1a7, "P"),
            Macro => (0x7f58b8, 0xab8be0, "M"),
            Heading => (0x5c666c, 0x98a1a7, "#"),
            Key => (0x5c666c, 0x98a1a7, "k"),
        };
        (c(if self.dark { dark } else { light }), letter)
    }
}

pub const LIGHT: &str = "Phoenix Light";
pub const DARK: &str = "Phoenix Dark";

/// Every colour a theme file can set: its group, its name in the file, and what it paints.
macro_rules! interface {
    ($($name:ident: $label:literal,)*) => {
        const INTERFACE: &[(&str, &str)] = &[$((stringify!($name), $label)),*];
        impl Theme {
            fn interface(&mut self, name: &str) -> Option<&mut Hsla> {
                match name {
                    $(stringify!($name) => Some(&mut self.$name),)*
                    _ => None,
                }
            }
        }
    };
}
interface! {
    accent: "Accent",
    on_accent: "Text on the accent",
    frame: "Window frame",
    panel: "Tool windows",
    editor: "Editor",
    popup: "Popups",
    text: "Text",
    muted: "Secondary text",
    faint: "Hints and line numbers",
    border: "Borders",
    hover: "Under the pointer",
    selected: "Selected row",
    selection: "Selected text",
    caret_row: "Current line",
    occurrence: "Same word elsewhere",
    guide: "Indent guides",
    error: "Errors",
    warning: "Warnings",
    added: "Added",
    changed: "Changed",
    removed: "Removed",
    added_bg: "Added lines",
    removed_bg: "Removed lines",
    paused_bg: "Stopped at a breakpoint",
}

const TERMINAL: [&str; 16] = [
    "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white", "bright_black", "bright_red", "bright_green", "bright_yellow",
    "bright_blue", "bright_magenta", "bright_cyan", "bright_white",
];

fn words(name: &str) -> String {
    let text = name.replace('_', " ");
    text[..1].to_uppercase() + &text[1..]
}

impl Theme {
    /// (group, name in the file, label, colour) for every colour.
    pub fn colors(&mut self) -> Vec<(&'static str, String, String, Hsla)> {
        let mut out: Vec<_> = INTERFACE.iter().map(|(name, label)| ("colors", name.to_string(), label.to_string(), *self.interface(name).unwrap())).collect();
        out.extend(Style::NAMES.iter().enumerate().map(|(i, name)| ("code", name.to_string(), words(name), self.code[i])));
        out.extend(TERMINAL.iter().enumerate().map(|(i, name)| ("terminal", name.to_string(), words(name), self.ansi[i])));
        out
    }

    pub fn set(&mut self, group: &str, name: &str, color: Hsla) {
        let slot = match group {
            // Its name before 0.8.
            "colors" => self.interface(if name == "island" { "panel" } else { name }),
            "code" => Style::NAMES.iter().position(|n| *n == name).map(|i| &mut self.code[i]),
            _ => TERMINAL.iter().position(|n| *n == name).map(|i| &mut self.ansi[i]),
        };
        if let Some(slot) = slot {
            *slot = color;
        }
    }

    fn with(mut self, name: &str, colors: &[(&str, u32)], code: &[(&str, u32)]) -> Self {
        self.name = name.into();
        colors.iter().for_each(|(n, v)| self.set("colors", n, c(*v)));
        for (name, value) in code {
            self.set("code", name, c(*value));
            // Names a palette leaves alone follow their nearest relative.
            let kin: &[&str] = match *name {
                "keyword" => &["escape", "constant", "tag", "label"],
                "comment" => &["doc_comment"],
                "function" => &["function_call", "attribute"],
                "field" => &["builtin"],
                "type" => &["module"],
                _ => &[],
            };
            kin.iter().for_each(|n| self.set("code", n, c(*value)));
        }
        self
    }
}

pub fn built_in() -> Vec<Theme> {
    vec![
        Theme::light(),
        Theme::light().with(
            "Paper",
            &[
                ("accent", 0xb8451f), ("frame", 0xe9e2d6), ("panel", 0xf7f2e8), ("editor", 0xfbf7ee), ("popup", 0xfffcf5), ("text", 0x2b2621), ("muted", 0x776c60),
                ("faint", 0xaa9f90), ("border", 0xded5c5), ("selected", 0xf3dcc9), ("selection", 0xf2d3bb), ("caret_row", 0xf4eee0), ("occurrence", 0xe8dfcd), ("guide", 0xe9e1d2),
            ],
            &[("keyword", 0xa8401c), ("string", 0x5b7a2e), ("comment", 0x9a8f80), ("function", 0x2f6690), ("number", 0x8a5a9e), ("type", 0x3f6f6a)],
        ),
        Theme::dark(),
        Theme::dark().with(
            "Ember",
            &[
                ("accent", 0xff6a2b), ("on_accent", 0x2a0d02), ("frame", 0x151110), ("panel", 0x1f1a18), ("editor", 0x1f1a18), ("popup", 0x2b2421), ("text", 0xdcd3cd),
                ("muted", 0x9c8f87), ("faint", 0x6a5f58), ("border", 0x352d29), ("selected", 0x4a2a1a), ("selection", 0x55321f), ("caret_row", 0x272120), ("occurrence", 0x3a312d), ("guide", 0x2f2825),
            ],
            &[("keyword", 0xff8a4f), ("string", 0xa9b665), ("comment", 0x857970), ("function", 0xf0c674), ("number", 0xd3869b), ("type", 0x89b4a8), ("field", 0xe3b7a0)],
        ),
        Theme::dark().with(
            "High Contrast",
            &[
                ("accent", 0x5ce1ec), ("on_accent", 0x000000), ("frame", 0x000000), ("panel", 0x000000), ("editor", 0x000000), ("popup", 0x101213), ("text", 0xffffff),
                ("muted", 0xc8d0d4), ("faint", 0x98a2a8), ("border", 0x5a6469), ("selected", 0x12545b), ("selection", 0x1b6a73), ("caret_row", 0x15191a), ("occurrence", 0x3a4347), ("guide", 0x33393c),
            ],
            &[("keyword", 0xffb07a), ("string", 0x9be8a4), ("comment", 0xb0b8bc), ("function", 0x8cc8ff), ("number", 0x6ee6f0), ("type", 0xa8d4ff), ("field", 0xeab0e0)],
        ),
    ]
}

// ---------------------------------------------------------------- files

/// A theme as people write it: a name, light or dark, and only the colours that differ.
#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
struct File {
    name: String,
    dark: bool,
    colors: BTreeMap<String, String>,
    code: BTreeMap<String, String>,
    terminal: BTreeMap<String, String>,
}

pub fn folder() -> PathBuf {
    phoenix_core::paths::config_dir().join("themes")
}

pub fn path_of(name: &str) -> PathBuf {
    folder().join(format!("{}.toml", name.replace(['/', ':', '\\'], "-")))
}

impl File {
    fn load(path: &std::path::Path) -> Result<Self> {
        Ok(toml::from_str(&std::fs::read_to_string(path)?)?)
    }

    fn theme(self) -> Theme {
        let mut theme = if self.dark { Theme::dark() } else { Theme::light() };
        theme.name = self.name;
        for (group, colors) in [("colors", self.colors), ("code", self.code), ("terminal", self.terminal)] {
            for (name, value) in colors {
                if let Some(color) = parse(&value) {
                    theme.set(group, &name, color);
                }
            }
        }
        theme
    }
}

/// `#RGB`, `#RRGGBB` or `#RRGGBBAA`.
pub fn parse(text: &str) -> Option<Hsla> {
    let digits = text.trim().trim_start_matches('#');
    let long: String = if digits.len() == 3 { digits.chars().flat_map(|c| [c, c]).collect() } else { digits.into() };
    let value = u32::from_str_radix(&long, 16).ok()?;
    match long.len() {
        6 => Some(c(value)),
        8 => Some(a(value)),
        _ => None,
    }
}

pub fn write(color: Hsla) -> String {
    let c: Rgba = color.into();
    let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
    let text = format!("#{:02x}{:02x}{:02x}", byte(c.r), byte(c.g), byte(c.b));
    if byte(c.a) == 255 { text } else { format!("{text}{:02x}", byte(c.a)) }
}

/// The user's own themes.
pub fn custom() -> Vec<Theme> {
    // Plugins bring themes in a folder of their own.
    let folders = std::iter::once(folder()).chain(phoenix_core::plugin::enabled().into_iter().map(|p| p.0.join("themes")));
    let files = folders.filter_map(|f| std::fs::read_dir(f).ok()).flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "toml"));
    let mut themes: Vec<Theme> = files.filter_map(|p| File::load(&p).map_err(|e| log::warn!("{}: {e:#}", p.display())).ok()).map(File::theme).collect();
    themes.sort_by_key(|t| t.name.to_lowercase());
    themes
}

/// Saves what differs from the built-in theme of the same lightness.
pub fn save(theme: &Theme) -> Result<()> {
    let mut base = if theme.dark { Theme::dark() } else { Theme::light() };
    let mut file = File { name: theme.name.clone(), dark: theme.dark, ..Default::default() };
    for ((group, name, _, color), (.., old)) in theme.clone().colors().into_iter().zip(base.colors()) {
        if write(color) != write(old) {
            let list = match group {
                "colors" => &mut file.colors,
                "code" => &mut file.code,
                _ => &mut file.terminal,
            };
            list.insert(name, write(color));
        }
    }
    std::fs::create_dir_all(folder())?;
    Ok(std::fs::write(path_of(&theme.name), toml::to_string_pretty(&file)?)?)
}

/// Reads a theme of ours, a VS Code colour theme (JSON) or a JetBrains colour scheme (.icls, .xml).
pub fn import(path: &std::path::Path) -> Result<Theme> {
    let text = std::fs::read_to_string(path)?;
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
    let mut theme = match path.extension().and_then(|e| e.to_str()) {
        Some("toml") => toml::from_str::<File>(&text)?.theme(),
        Some("json" | "jsonc") => from_vscode(&text)?,
        Some("icls" | "xml") => from_jetbrains(&text)?,
        _ => anyhow::bail!("choose a .toml, .json or .icls file"),
    };
    if theme.name.is_empty() {
        theme.name = stem;
    }
    if built_in().iter().any(|t| t.name == theme.name) {
        theme.name += " copy";
    }
    save(&theme)?;
    Ok(theme)
}

/// Fills what other formats leave open from the colours they do give.
fn round_out(theme: &mut Theme, given: &std::collections::HashSet<&str>) {
    let (back, text) = (theme.editor, theme.text);
    let mix = |amount: f32| back.blend(text.opacity(amount));
    let shade = if theme.dark { gpui::black() } else { gpui::black().opacity(0.6) };
    for (name, color) in [
        ("panel", back),
        ("popup", if theme.dark { mix(0.06) } else { back }),
        ("frame", back.blend(shade.opacity(if theme.dark { 0.3 } else { 0.12 }))),
        ("muted", mix(0.62)),
        ("faint", mix(0.38)),
        ("border", mix(0.12)),
        ("guide", mix(0.09)),
        ("occurrence", mix(0.14)),
        ("caret_row", mix(0.04)),
        ("selected", back.blend(theme.accent.opacity(0.25))),
        ("selection", back.blend(theme.accent.opacity(0.35))),
    ] {
        if !given.contains(name) {
            theme.set("colors", name, color);
        }
    }
    let ink = theme.accent;
    let luminance = { let c: Rgba = ink.into(); 0.3 * c.r + 0.59 * c.g + 0.11 * c.b };
    theme.on_accent = if luminance > 0.55 { gpui::black().opacity(0.9) } else { gpui::white() };
}

fn is_dark(color: Hsla) -> bool {
    color.l < 0.5
}

fn from_vscode(text: &str) -> Result<Theme> {
    // Theme files are JSON with comments and trailing commas.
    let mut clean = String::with_capacity(text.len());
    let (mut quoted, mut chars) = (false, text.chars().peekable());
    while let Some(ch) = chars.next() {
        match ch {
            '\\' if quoted => { clean.push(ch); clean.extend(chars.next()); }
            '"' => { quoted = !quoted; clean.push(ch); }
            '/' if !quoted && chars.peek() == Some(&'/') => { while chars.peek().is_some_and(|c| *c != '\n') { chars.next(); } }
            '/' if !quoted && chars.peek() == Some(&'*') => { let mut last = ' '; chars.next(); for c in chars.by_ref() { if last == '*' && c == '/' { break; } last = c; } }
            '}' | ']' if !quoted => { while clean.ends_with(|c: char| c.is_whitespace() || c == ',') { clean.pop(); } clean.push(ch); }
            _ => clean.push(ch),
        }
    }
    let json: serde_json::Value = serde_json::from_str(&clean).context("this is not a VS Code colour theme")?;
    let color = |key: &str| json["colors"][key].as_str().and_then(parse);
    let back = color("editor.background").context("the theme has no editor background")?;
    let mut theme = if json["type"].as_str().map_or(is_dark(back), |t| t != "light") { Theme::dark() } else { Theme::light() };
    theme.name = json["name"].as_str().unwrap_or_default().to_string();
    let mut given = std::collections::HashSet::new();
    for (ours, keys) in [
        ("editor", &["editor.background"][..]),
        ("text", &["editor.foreground", "foreground"]),
        ("accent", &["button.background", "focusBorder", "activityBarBadge.background"]),
        ("panel", &["sideBar.background"]),
        ("frame", &["titleBar.activeBackground", "activityBar.background"]),
        ("popup", &["editorWidget.background", "quickInput.background"]),
        ("faint", &["editorLineNumber.foreground"]),
        ("selection", &["editor.selectionBackground"]),
        ("caret_row", &["editor.lineHighlightBackground"]),
        ("selected", &["list.activeSelectionBackground"]),
        ("error", &["editorError.foreground", "errorForeground"]),
        ("warning", &["editorWarning.foreground"]),
        ("added", &["gitDecoration.untrackedResourceForeground", "editorGutter.addedBackground"]),
        ("changed", &["gitDecoration.modifiedResourceForeground", "editorGutter.modifiedBackground"]),
    ] {
        if let Some(found) = keys.iter().find_map(|k| color(k)) {
            // Translucent colours are meant to lie on the editor.
            theme.set("colors", ours, if found.a < 1. { back.blend(found) } else { found });
            given.insert(ours);
        }
    }
    for (i, name) in ["Black", "Red", "Green", "Yellow", "Blue", "Magenta", "Cyan", "White"].iter().enumerate() {
        for (offset, lead) in [(0, ""), (8, "Bright")] {
            if let Some(found) = color(&format!("terminal.ansi{lead}{name}")) {
                theme.ansi[i + offset] = found;
            }
        }
    }
    // The most specific scope a rule names wins, as in the editor it was made for.
    let mut best: BTreeMap<&str, (usize, Hsla)> = BTreeMap::new();
    for rule in json["tokenColors"].as_array().into_iter().flatten() {
        let Some(ink) = rule["settings"]["foreground"].as_str().and_then(parse) else { continue };
        let scopes: Vec<&str> = match &rule["scope"] {
            serde_json::Value::String(s) => s.split(',').map(str::trim).collect(),
            serde_json::Value::Array(list) => list.iter().filter_map(|v| v.as_str()).collect(),
            _ => continue,
        };
        for (style, targets) in SCOPES {
            for scope in &scopes {
                if targets.iter().any(|t| t == scope || t.strip_prefix(scope).is_some_and(|rest| rest.starts_with('.'))) {
                    let entry = best.entry(style).or_insert((0, ink));
                    if scope.len() >= entry.0 {
                        *entry = (scope.len(), ink);
                    }
                }
            }
        }
    }
    let plain = theme.text;
    Style::NAMES.iter().for_each(|n| theme.set("code", n, best.get(n).map_or(plain, |b| b.1)));
    round_out(&mut theme, &given);
    Ok(theme)
}

const SCOPES: &[(&str, &[&str])] = &[
    ("keyword", &["keyword.control", "keyword.other", "storage.type", "storage.modifier"]),
    ("string", &["string.quoted.double"]),
    ("escape", &["constant.character.escape"]),
    ("number", &["constant.numeric"]),
    ("constant", &["constant.language", "variable.other.constant"]),
    ("comment", &["comment.line"]),
    ("doc_comment", &["comment.block.documentation"]),
    ("function", &["entity.name.function"]),
    ("function_call", &["entity.name.function"]),
    ("builtin", &["support.function"]),
    ("module", &["entity.name.namespace"]),
    ("type", &["entity.name.type.class", "support.type"]),
    ("field", &["variable.other.property", "variable.other.object.property"]),
    ("tag", &["entity.name.tag"]),
    ("attribute", &["entity.other.attribute-name"]),
    ("heading", &["markup.heading"]),
    ("operator", &["keyword.operator"]),
    ("parameter", &["variable.parameter"]),
];

fn from_jetbrains(text: &str) -> Result<Theme> {
    // `<option name="KEY" value="cc7832"/>` for colours, and nested FOREGROUND values for code.
    let field = |tag: &str, key: &str| tag.split(&format!("{key}=\"")).nth(1).and_then(|r| r.split('"').next()).map(str::to_string);
    let mut plain: BTreeMap<String, Hsla> = BTreeMap::new();
    let mut current = String::new();
    for tag in text.split('<').filter(|t| t.starts_with("option") || t.starts_with("scheme")) {
        let Some(name) = field(tag, "name") else { continue };
        if tag.starts_with("scheme") {
            plain.insert(format!("scheme:{name}"), gpui::black());
            continue;
        }
        match field(tag, "value").as_deref().and_then(|v| parse(&format!("{v:0>6}"))) {
            Some(color) if matches!(name.as_str(), "FOREGROUND" | "BACKGROUND") => { plain.insert(format!("{current}.{name}"), color); }
            Some(color) => { plain.insert(name, color); }
            None => current = name,
        }
    }
    let get = |keys: &[&str]| keys.iter().find_map(|k| plain.get(*k)).copied();
    let back = get(&["TEXT.BACKGROUND", "GUTTER_BACKGROUND"]).context("this scheme inherits its background; export it with all colours")?;
    let mut theme = if is_dark(back) { Theme::dark() } else { Theme::light() };
    theme.name = plain.keys().find_map(|k| k.strip_prefix("scheme:")).unwrap_or_default().to_string();
    let mut given = std::collections::HashSet::from(["editor"]);
    theme.editor = back;
    for (ours, keys) in [
        ("text", &["TEXT.FOREGROUND"][..]),
        ("selection", &["SELECTION_BACKGROUND"]),
        ("caret_row", &["CARET_ROW_COLOR"]),
        ("faint", &["LINE_NUMBERS_COLOR"]),
        ("guide", &["INDENT_GUIDE"]),
        ("added", &["ADDED_LINES_COLOR"]),
        ("changed", &["MODIFIED_LINES_COLOR"]),
    ] {
        if let Some(found) = get(keys) {
            theme.set("colors", ours, found);
            given.insert(ours);
        }
    }
    for (style, keys) in [
        ("keyword", &["DEFAULT_KEYWORD.FOREGROUND"][..]),
        ("string", &["DEFAULT_STRING.FOREGROUND"]),
        ("escape", &["DEFAULT_VALID_STRING_ESCAPE.FOREGROUND"]),
        ("number", &["DEFAULT_NUMBER.FOREGROUND"]),
        ("constant", &["DEFAULT_CONSTANT.FOREGROUND"]),
        ("comment", &["DEFAULT_LINE_COMMENT.FOREGROUND", "DEFAULT_BLOCK_COMMENT.FOREGROUND"]),
        ("doc_comment", &["DEFAULT_DOC_COMMENT.FOREGROUND"]),
        ("function", &["DEFAULT_FUNCTION_DECLARATION.FOREGROUND", "DEFAULT_FUNCTION_CALL.FOREGROUND"]),
        ("function_call", &["DEFAULT_FUNCTION_CALL.FOREGROUND", "DEFAULT_FUNCTION_DECLARATION.FOREGROUND"]),
        ("type", &["DEFAULT_CLASS_NAME.FOREGROUND", "DEFAULT_CLASS_REFERENCE.FOREGROUND"]),
        ("field", &["DEFAULT_INSTANCE_FIELD.FOREGROUND"]),
        ("parameter", &["DEFAULT_PARAMETER.FOREGROUND"]),
        ("tag", &["DEFAULT_TAG.FOREGROUND"]),
        ("attribute", &["DEFAULT_ATTRIBUTE.FOREGROUND"]),
    ] {
        theme.set("code", style, get(keys).unwrap_or(theme.text));
    }
    round_out(&mut theme, &given);
    Ok(theme)
}

fn palette(colors: [u32; 24]) -> [Hsla; 24] {
    colors.map(c)
}
fn ansi(colors: [u32; 16]) -> [Hsla; 16] {
    colors.map(c)
}

/// Parses `#RRGGBB` from a language pack.
pub fn hex(text: &str) -> Hsla {
    c(u32::from_str_radix(text.trim_start_matches('#'), 16).unwrap_or(0x8b9398))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn colours_round_trip() {
        for text in ["#ff6a2b", "#1c1f2110", "#000000"] {
            assert_eq!(write(parse(text).unwrap()), text);
        }
        assert_eq!(write(parse("fff").unwrap()), "#ffffff");
        assert!(parse("#12").is_none() && parse("nope").is_none());
    }

    #[core::prelude::v1::test]
    fn imports_other_formats() {
        let code = r##"{ // a comment
            "name": "T", "type": "dark", "colors": { "editor.background": "#101010", "editor.foreground": "#eeeeee", "button.background": "#3366ff", },
            "tokenColors": [ { "scope": ["keyword", "storage.type"], "settings": { "foreground": "#ff0000" } }, { "scope": "string, constant.numeric", "settings": { "foreground": "#00ff00" } }, ] }"##;
        let t = from_vscode(code).unwrap();
        assert!(t.dark && t.name == "T");
        assert_eq!((write(t.editor), write(t.accent)), ("#101010".into(), "#3366ff".into()));
        let mut t = t;
        let code: BTreeMap<String, String> = t.colors().into_iter().filter(|c| c.0 == "code").map(|c| (c.1, write(c.3))).collect();
        assert_eq!((code["keyword"].as_str(), code["string"].as_str(), code["number"].as_str(), code["comment"].as_str()), ("#ff0000", "#00ff00", "#00ff00", "#eeeeee"));
        let scheme = r#"<scheme name="Night2" version="142"><colors><option name="CARET_ROW_COLOR" value="323232"/></colors><attributes>
            <option name="TEXT"><value><option name="FOREGROUND" value="a9b7c6"/><option name="BACKGROUND" value="2b2b2b"/></value></option>
            <option name="DEFAULT_KEYWORD"><value><option name="FOREGROUND" value="cc7832"/></value></option></attributes></scheme>"#;
        let mut t = from_jetbrains(scheme).unwrap();
        assert!(t.dark && t.name == "Night2");
        assert_eq!((write(t.editor), write(t.caret_row)), ("#2b2b2b".into(), "#323232".into()));
        assert_eq!(t.colors().iter().find(|c| c.1 == "keyword").map(|c| write(c.3)).unwrap(), "#cc7832");
    }
}
