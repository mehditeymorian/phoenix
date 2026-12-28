//! Colours. Two themes that share one accent: the turquoise of glazed tile.
use gpui::{App, Global, Hsla, Rgba, WindowAppearance, rgb, rgba};
use kargah_core::{git::ChangeKind, lsp::Severity, pack::Style, syntax::SymbolKind};

#[derive(Clone)]
pub struct Theme {
    pub dark: bool,
    /// Behind the islands.
    pub frame: Hsla,
    pub island: Hsla,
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
    pub changed_bg: Hsla,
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
            dark: false,
            frame: c(0xe7ebec),
            island: c(0xfafbfb),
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
            changed_bg: c(0xe3edfa),
            removed_bg: c(0xf8e4e4),
            paused_bg: c(0xfdf0cd),
            shadow: a(0x10303824),
            code: palette([
                0x0033b3, 0x067d17, 0x0037a6, 0x1750eb, 0x871094, 0x868c90, 0x5d7f66, 0x00627a, 0x2f6a7c, 0x1c1f21, 0x871094, 0x1c1f21,
                0x1c1f21, 0x7a4ea3, 0x3d4347, 0x3d4347, 0x0033b3, 0x9e6a03, 0x4a86d0, 0x55606a, 0x0033b3, 0x08808a, 0x1c1f21, 0x1c1f21,
            ]),
            ansi: ansi([
                0x1c1f21, 0xc0353a, 0x2f8a3e, 0xa56b00, 0x2f62c4, 0x9338a8, 0x08808a, 0x6b7378, 0x8c9398, 0xdb5257, 0x47a457, 0xc08a1c, 0x4f82e0,
                0xb05cc4, 0x1fa0ab, 0x2b2f32,
            ]),
        }
    }

    pub fn dark() -> Self {
        Self {
            dark: true,
            frame: c(0x141617),
            island: c(0x1d2021),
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
            changed_bg: c(0x20324a),
            removed_bg: c(0x412628),
            paused_bg: c(0x47401f),
            shadow: a(0x00000080),
            code: palette([
                0xcf8e6d, 0x6aab73, 0xcf8e6d, 0x2aacb8, 0xc77dbb, 0x7a8287, 0x5f826b, 0x56a8f5, 0x7bb4e3, 0xced3d6, 0xc77dbb, 0xced3d6,
                0xced3d6, 0xc99ad0, 0xaab1b5, 0xaab1b5, 0xd5b778, 0xb3ae60, 0x56a8f5, 0xa3afb7, 0xcf8e6d, 0x35b4bf, 0xced3d6, 0xced3d6,
            ]),
            ansi: ansi([
                0x2b3032, 0xf0676c, 0x6aab73, 0xd8a657, 0x5c97de, 0xc77dbb, 0x35b4bf, 0xced3d6, 0x6d757a, 0xff8a8e, 0x86c48e, 0xecc27a, 0x82b2ee,
                0xdc9fd2, 0x63ccd5, 0xf2f5f6,
            ]),
        }
    }

    pub fn of(cx: &App) -> &Theme {
        cx.global::<Theme>()
    }

    /// `choice` is `light`, `dark` or anything else for "follow the system".
    pub fn pick(choice: &str, appearance: WindowAppearance) -> Self {
        let dark = match choice {
            "light" => false,
            "dark" => true,
            _ => matches!(appearance, WindowAppearance::Dark | WindowAppearance::VibrantDark),
        };
        if dark { Self::dark() } else { Self::light() }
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
