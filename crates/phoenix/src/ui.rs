//! Small shared pieces, so every panel and popup looks and behaves the same.
use crate::assets::CODE_FONT;
use crate::theme::{self, Theme};
use gpui::*;
use phoenix_core::{pack::Manifest, syntax::SymbolKind};

pub fn icon(name: &str, color: Hsla) -> Svg {
    svg().path(format!("icons/{name}.svg")).size(px(16.)).flex_none().text_color(color)
}

pub fn small_icon(name: &str, color: Hsla) -> Svg {
    icon(name, color).size(px(14.))
}

/// An icon button with a tooltip and optional shortcut.
pub fn icon_button(id: impl Into<ElementId>, name: &str, tip: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    let theme = Theme::of(cx);
    let (tip, hover) = (tip.into(), theme.hover);
    div()
        .id(id)
        .size(px(26.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .tooltip(move |_, cx| tooltip(tip.clone(), cx))
        .child(icon(name, theme.muted))
}

pub struct Tip(SharedString);

/// Set while a menu is open, so the tip of the button that opened it does not cover the menu.
pub static MENU_OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn tooltip(text: SharedString, cx: &mut App) -> AnyView {
    cx.new(|_| Tip(text)).into()
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        if MENU_OPEN.load(std::sync::atomic::Ordering::Relaxed) {
            return div();
        }
        div().pt(px(6.)).pl(px(4.)).child(
            div()
                .px(px(8.))
                .py(px(4.))
                .max_w(px(420.))
                .rounded(px(6.))
                .bg(theme.popup)
                .border_1()
                .border_color(theme.border)
                .shadow_md()
                .text_size(px(12.))
                .text_color(theme.text)
                .child(self.0.clone()),
        )
    }
}

pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>, primary: bool, cx: &App) -> Stateful<Div> {
    let theme = Theme::of(cx);
    let base = div()
        .id(id)
        .h(px(28.))
        .px(px(12.))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .rounded(px(7.))
        .text_size(px(13.))
        .cursor_pointer()
        .whitespace_nowrap()
        .child(label.into());
    if primary {
        base.bg(theme.accent).text_color(theme.on_accent).hover(|s| s.opacity(0.9))
    } else {
        let hover = theme.hover;
        base.border_1().border_color(theme.border).text_color(theme.text).hover(move |s| s.bg(hover))
    }
}

pub fn checkbox(id: impl Into<ElementId>, checked: bool, cx: &App) -> Stateful<Div> {
    let theme = Theme::of(cx);
    let base = div().id(id).size(px(15.)).flex_none().flex().items_center().justify_center().rounded(px(4.)).cursor_pointer();
    if checked {
        base.bg(theme.accent).child(icon("check", theme.on_accent).size(px(12.)))
    } else {
        base.border_1().border_color(theme.faint)
    }
}

/// The two-letter badge that stands for a language.
pub fn file_badge(manifest: Option<&Manifest>, cx: &App) -> AnyElement {
    let theme = Theme::of(cx);
    match manifest.filter(|m| !m.badge.is_empty()) {
        Some(manifest) => {
            let color = theme::hex(&manifest.color);
            let ink = if theme.dark { color.blend(gpui::white().opacity(0.18)) } else { color.blend(gpui::black().opacity(0.18)) };
            div()
                .size(px(16.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .bg(color.opacity(if theme.dark { 0.24 } else { 0.18 }))
                .text_color(ink)
                .font_family(CODE_FONT)
                .font_weight(FontWeight::BOLD)
                .text_size(px(8.5))
                .line_height(px(10.))
                .child(SharedString::from(manifest.badge.clone()))
                .into_any_element()
        }
        None => icon("file", theme.faint).into_any_element(),
    }
}

pub fn symbol_badge(kind: SymbolKind, cx: &App) -> Div {
    let theme = Theme::of(cx);
    let (color, letter) = theme.symbol(kind);
    div()
        .size(px(16.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(color.opacity(0.75))
        .bg(color.opacity(0.12))
        .text_color(color)
        .font_family(CODE_FONT)
        .font_weight(FontWeight::BOLD)
        .text_size(px(9.5))
        .line_height(px(11.))
        .child(letter)
}

/// Text with the characters a query matched picked out.
pub fn matched_text(text: &str, positions: &[usize], cx: &App) -> StyledText {
    let theme = Theme::of(cx);
    let style = HighlightStyle { color: Some(theme.accent), font_weight: Some(FontWeight::SEMIBOLD), ..Default::default() };
    let mut ranges: Vec<(std::ops::Range<usize>, HighlightStyle)> = Vec::new();
    for &at in positions {
        let Some(c) = text.get(at..).and_then(|t| t.chars().next()) else { continue };
        match ranges.last_mut() {
            Some((range, _)) if range.end == at => range.end += c.len_utf8(),
            _ => ranges.push((at..at + c.len_utf8(), style)),
        }
    }
    StyledText::new(text.to_string()).with_highlights(ranges)
}

/// A floating surface.
/// The first letter of a project on a colour of its own, the same everywhere.
pub fn project_badge(name: &str, side: f32, cx: &App) -> Div {
    let theme = Theme::of(cx);
    let initial: String = name.chars().filter(|c| c.is_alphanumeric()).take(1).collect::<String>().to_uppercase();
    let hash = name.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
    let hue = [0.56, 0.08, 0.38, 0.74, 0.92, 0.13, 0.64][hash as usize % 7];
    let color = hsla(hue, if theme.dark { 0.42 } else { 0.52 }, if theme.dark { 0.42 } else { 0.47 }, 1.);
    div().size(px(side)).flex_none().flex().items_center().justify_center().rounded(px(side / 4.)).bg(color).text_color(gpui::white()).text_size(px(side * 0.55)).font_weight(FontWeight::BOLD).child(initial)
}

pub fn popup(cx: &App) -> Div {
    let theme = Theme::of(cx);
    div()
        .bg(theme.popup)
        .border_1()
        .border_color(theme.border)
        .rounded(px(10.))
        .shadow(vec![BoxShadow { color: theme.shadow, offset: point(px(0.), px(10.)), blur_radius: px(32.), spread_radius: px(-4.), inset: false }])
        .text_color(theme.text)
        .occlude()
}

/// Room that a title row leaves for the buttons that minimize and close its window.
pub const BUTTONS: f32 = 66.;

/// The title row of a tool window.
pub fn panel_header(title: impl Into<SharedString>, cx: &App) -> Div {
    let theme = Theme::of(cx);
    div()
        .h(px(36.))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(2.))
        .pl(px(14.))
        // The window's own buttons are there.
        .pr(px(BUTTONS))
        .child(div().flex_1().truncate().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(theme.text).child(title.into()))
}

pub fn empty(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .p(px(20.))
        .text_size(px(13.))
        .text_color(Theme::of(cx).muted)
        .text_center()
        .child(div().max_w(px(320.)).child(text.into()))
}

/// Shown while dragging a divider; draws nothing.
pub struct NoDrag;
impl Render for NoDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// Runs a callback-style engine request and hands its answer to async UI code.
pub fn ask<T: Send + 'static>(start: impl FnOnce(Box<dyn FnOnce(T) + Send>)) -> futures::channel::oneshot::Receiver<T> {
    let (sender, receiver) = futures::channel::oneshot::channel();
    start(Box::new(move |value| {
        let _ = sender.send(value);
    }));
    receiver
}
