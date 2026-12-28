//! Just enough Markdown for documentation cards and agent messages.
use crate::assets::CODE_FONT;
use crate::theme::Theme;
use gpui::*;
use std::ops::Range;

pub fn render(text: &str, cx: &App) -> Div {
    let theme = Theme::of(cx);
    let mut root = div().flex().flex_col().gap(px(8.)).line_height(relative(1.5));
    let mut lines = text.lines().peekable();
    let mut paragraph: Vec<String> = Vec::new();
    fn flush(paragraph: &mut Vec<String>, root: Div, cx: &App) -> Div {
        if paragraph.is_empty() {
            return root;
        }
        let text = std::mem::take(paragraph).join(" ");
        root.child(div().child(inline(&text, cx)))
    }
    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            root = flush(&mut paragraph, root, cx);
            let mut code = String::new();
            for line in lines.by_ref() {
                if line.trim_start().starts_with("```") {
                    break;
                }
                code.push_str(line);
                code.push('\n');
            }
            root = root.child(
                div()
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(7.))
                    .bg(theme.hover)
                    .font_family(CODE_FONT)
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .child(code.trim_end().to_string().replace('\t', "    ")),
            );
        } else if trimmed.is_empty() {
            root = flush(&mut paragraph, root, cx);
        } else if trimmed.chars().all(|c| c == '-') && trimmed.len() >= 3 {
            root = flush(&mut paragraph, root, cx).child(div().h(px(1.)).bg(theme.border));
        } else if let Some(heading) = trimmed.strip_prefix('#') {
            root = flush(&mut paragraph, root, cx);
            root = root.child(div().font_weight(FontWeight::SEMIBOLD).child(inline(heading.trim_start_matches('#').trim(), cx)));
        } else if let Some((marker, item)) = list_item(trimmed) {
            root = flush(&mut paragraph, root, cx);
            let depth = (line.len() - line.trim_start().len()) / 2;
            root = root.child(
                div()
                    .flex()
                    .gap(px(8.))
                    .pl(px(depth as f32 * 14.))
                    .child(div().flex_none().text_color(theme.muted).child(marker))
                    .child(div().flex_1().min_w(px(0.)).child(inline(item, cx))),
            );
        } else {
            paragraph.push(trimmed.to_string());
        }
    }
    flush(&mut paragraph, root, cx)
}

fn list_item(line: &str) -> Option<(String, &str)> {
    if let Some(item) = line.strip_prefix("- ").or(line.strip_prefix("* ")) {
        return Some(("•".into(), item));
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let item = line[digits..].strip_prefix(". ")?;
    (digits > 0).then(|| (format!("{}.", &line[..digits]), item))
}

/// `code`, **strong** and [links](…).
fn inline(source: &str, cx: &App) -> StyledText {
    let theme = Theme::of(cx);
    let code = HighlightStyle { color: Some(theme.accent), background_color: Some(theme.hover), ..Default::default() };
    let strong = HighlightStyle { font_weight: Some(FontWeight::SEMIBOLD), ..Default::default() };
    let link = HighlightStyle { color: Some(theme.accent), ..Default::default() };
    let mut out = String::new();
    let mut marks: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut rest = source;
    while !rest.is_empty() {
        let start = out.len();
        if let Some((inner, after)) = rest.strip_prefix('`').and_then(|r| r.split_once('`')) {
            out.push_str(inner);
            marks.push((start..out.len(), code));
            rest = after;
        } else if let Some((inner, after)) = rest.strip_prefix("**").and_then(|r| r.split_once("**")) {
            out.push_str(inner);
            marks.push((start..out.len(), strong));
            rest = after;
        } else if let Some((label, after)) = rest.strip_prefix('[').and_then(|r| r.split_once("]("))
            && let Some((_, after)) = after.split_once(')')
        {
            out.push_str(label.trim_matches('`'));
            marks.push((start..out.len(), link));
            rest = after;
        } else {
            let mut chars = rest.chars();
            let c = chars.next().unwrap();
            if c == '\\' && chars.clone().next().is_some_and(|n| n.is_ascii_punctuation()) {
                out.push(chars.next().unwrap());
            } else {
                out.push(c);
            }
            rest = chars.as_str();
        }
    }
    marks.retain(|(range, _)| !range.is_empty());
    StyledText::new(out).with_highlights(marks)
}
