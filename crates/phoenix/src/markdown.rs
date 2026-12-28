//! Markdown, drawn natively. One model serves the preview, documentation cards and agent messages.
use crate::assets::CODE_FONT;
use crate::theme::Theme;
use crate::ui::checkbox;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use phoenix_core::pack::{Registry, Style};
use phoenix_core::syntax;
use pulldown_cmark::{Alignment, BlockQuoteKind, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Clone, Copy, Default, PartialEq)]
struct Look {
    strong: bool,
    emphasis: bool,
    strike: bool,
    code: bool,
    link: bool,
}

#[derive(Default, Clone)]
pub struct Line {
    pub text: String,
    looks: Vec<(Range<usize>, Look)>,
    links: Vec<(Range<usize>, String)>,
}

pub enum Block {
    Heading(u8, Line),
    Paragraph(Line),
    Code { language: String, text: String, colors: Vec<(Range<usize>, Style)> },
    /// The number of the first item, for a numbered list.
    List(Option<u64>, Vec<Item>),
    Quote(Option<BlockQuoteKind>, Vec<Block>),
    Table(Vec<Alignment>, Vec<Vec<Line>>),
    Image { source: String, alt: String },
    Rule,
}

pub struct Item {
    /// Ticked or not, and where the brackets are in the source.
    task: Option<(bool, Range<usize>)>,
    blocks: Vec<Block>,
}

pub struct Document {
    /// Top-level blocks with the source they come from.
    pub blocks: Vec<(Range<usize>, Block)>,
}

struct Reader<'a> {
    events: std::iter::Peekable<pulldown_cmark::OffsetIter<'a>>,
    packs: Option<&'a Registry>,
}

impl Reader<'_> {
    fn blocks(&mut self) -> Vec<(Range<usize>, Block)> {
        let mut out: Vec<(Range<usize>, Block)> = Vec::new();
        while let Some((event, range)) = self.events.peek().cloned() {
            match event {
                Event::End(_) => break,
                Event::Start(tag) if !is_inline(&tag) => {
                    self.events.next();
                    if let Some(block) = self.block(tag) {
                        out.push((range, block));
                    }
                }
                Event::Rule => {
                    self.events.next();
                    out.push((range, Block::Rule));
                }
                Event::Html(_) => {
                    self.events.next();
                }
                // Tight list items hold text without a paragraph around it.
                _ => {
                    let before = out.len();
                    let (line, images) = self.line();
                    if !line.text.trim().is_empty() {
                        out.push((range.clone(), Block::Paragraph(line)));
                    }
                    out.extend(images.into_iter().map(|b| (range.clone(), b)));
                    if out.len() == before && matches!(self.events.peek(), Some((e, r)) if *r == range && !matches!(e, Event::End(_))) {
                        self.events.next();
                    }
                }
            }
        }
        out
    }

    fn inside(&mut self) -> Vec<Block> {
        let blocks = self.blocks().into_iter().map(|b| b.1).collect();
        self.events.next();
        blocks
    }

    fn block(&mut self, tag: Tag) -> Option<Block> {
        match tag {
            Tag::Paragraph => {
                let (line, mut images) = self.line();
                self.events.next();
                if line.text.trim().is_empty() && !images.is_empty() {
                    return if images.len() == 1 { images.pop() } else { Some(Block::Quote(None, images)) };
                }
                Some(Block::Paragraph(line))
            }
            Tag::Heading { level, .. } => {
                let (line, _) = self.line();
                self.events.next();
                Some(Block::Heading(level as u8, line))
            }
            Tag::CodeBlock(kind) => {
                let language = match kind {
                    CodeBlockKind::Fenced(info) => info.split([' ', ',', '{']).next().unwrap_or("").to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                let mut text = String::new();
                while let Some((event, _)) = self.events.next() {
                    match event {
                        Event::Text(part) => text.push_str(&part),
                        Event::End(_) => break,
                        _ => {}
                    }
                }
                text.truncate(text.trim_end().len());
                let pack = self.packs.and_then(|p| p.load_named(&language));
                let colors = pack.and_then(|p| syntax::parse(&p, &text, None).map(|t| syntax::highlight(&p, &t, &text, 0..text.len()))).unwrap_or_default();
                Some(Block::Code { language, text, colors })
            }
            Tag::List(first) => {
                let mut items = Vec::new();
                while let Some((Event::Start(Tag::Item), _)) = self.events.peek() {
                    self.events.next();
                    let mut task = None;
                    // A loose item wraps its text, and the marker with it, in a paragraph.
                    let wrapped = matches!(self.events.peek(), Some((Event::Start(Tag::Paragraph), _)));
                    if let Some((Event::TaskListMarker(on), range)) = self.events.peek().cloned() {
                        self.events.next();
                        task = Some((on, range));
                    }
                    let mut blocks = Vec::new();
                    if wrapped {
                        self.events.next();
                        if let Some((Event::TaskListMarker(on), range)) = self.events.peek().cloned() {
                            self.events.next();
                            task = Some((on, range));
                        }
                        let (line, images) = self.line();
                        self.events.next();
                        blocks.push(Block::Paragraph(line));
                        blocks.extend(images);
                    }
                    blocks.extend(self.inside());
                    items.push(Item { task, blocks });
                }
                self.events.next();
                Some(Block::List(first, items))
            }
            Tag::BlockQuote(kind) => Some(Block::Quote(kind, self.inside())),
            Tag::Table(align) => {
                let mut rows = Vec::new();
                while let Some((event, _)) = self.events.next() {
                    match event {
                        Event::Start(Tag::TableHead | Tag::TableRow) => rows.push(Vec::new()),
                        Event::Start(Tag::TableCell) => {
                            let (line, _) = self.line();
                            self.events.next();
                            if let Some(row) = rows.last_mut() {
                                row.push(line);
                            }
                        }
                        Event::End(TagEnd::Table) => break,
                        _ => {}
                    }
                }
                Some(Block::Table(align, rows))
            }
            Tag::HtmlBlock | Tag::MetadataBlock(_) => {
                while !matches!(self.events.next(), None | Some((Event::End(TagEnd::HtmlBlock | TagEnd::MetadataBlock(_)), _))) {}
                None
            }
            _ => {
                let mut blocks = self.inside();
                if blocks.len() == 1 { blocks.pop() } else { Some(Block::Quote(None, blocks)) }
            }
        }
    }

    /// Text up to the end of the block that holds it. Images are lifted out, to stand on their own.
    fn line(&mut self) -> (Line, Vec<Block>) {
        let (mut line, mut images, mut look) = (Line::default(), Vec::new(), Look::default());
        let mut links: Vec<(usize, String)> = Vec::new();
        fn push(line: &mut Line, text: &str, look: Look) {
            let start = line.text.len();
            line.text.push_str(text);
            if look != Look::default() && !text.is_empty() {
                line.looks.push((start..line.text.len(), look));
            }
        }
        while let Some((event, _)) = self.events.peek() {
            match event {
                Event::Start(tag) if !is_inline(tag) => break,
                Event::End(end) if !matches!(end, TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link | TagEnd::Image | TagEnd::Superscript | TagEnd::Subscript) => break,
                Event::Rule | Event::Html(_) => break,
                _ => {}
            }
            match self.events.next().unwrap().0 {
                Event::Text(text) => push(&mut line, &text, look),
                Event::Code(text) => push(&mut line, &text, Look { code: true, ..look }),
                Event::InlineMath(text) | Event::DisplayMath(text) => push(&mut line, &text, Look { code: true, ..look }),
                Event::SoftBreak => push(&mut line, " ", Look::default()),
                Event::HardBreak => push(&mut line, "\n", Look::default()),
                Event::InlineHtml(tag) if tag.starts_with("<br") => push(&mut line, "\n", Look::default()),
                Event::FootnoteReference(name) => push(&mut line, &format!("[{name}]"), look),
                Event::Start(Tag::Strong) => look.strong = true,
                Event::End(TagEnd::Strong) => look.strong = false,
                Event::Start(Tag::Emphasis) => look.emphasis = true,
                Event::End(TagEnd::Emphasis) => look.emphasis = false,
                Event::Start(Tag::Strikethrough) => look.strike = true,
                Event::End(TagEnd::Strikethrough) => look.strike = false,
                Event::Start(Tag::Link { dest_url, .. }) => {
                    look.link = true;
                    links.push((line.text.len(), dest_url.to_string()));
                }
                Event::End(TagEnd::Link) => {
                    look.link = false;
                    if let Some((start, url)) = links.pop().filter(|l| l.0 < line.text.len()) {
                        line.links.push((start..line.text.len(), url));
                    }
                }
                Event::Start(Tag::Image { dest_url, .. }) => {
                    let mut alt = String::new();
                    while let Some((event, _)) = self.events.next() {
                        match event {
                            Event::Text(t) => alt.push_str(&t),
                            Event::End(TagEnd::Image) => break,
                            _ => {}
                        }
                    }
                    images.push(Block::Image { source: dest_url.to_string(), alt });
                }
                _ => {}
            }
        }
        (line, images)
    }
}

fn is_inline(tag: &Tag) -> bool {
    matches!(tag, Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Link { .. } | Tag::Image { .. } | Tag::Superscript | Tag::Subscript)
}

pub fn parse(text: &str, packs: Option<&Registry>) -> Document {
    let options = Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_GFM | Options::ENABLE_FOOTNOTES | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS;
    let mut reader = Reader { events: Parser::new_ext(text, options).into_offset_iter().peekable(), packs };
    let mut blocks = Vec::new();
    while reader.events.peek().is_some() {
        blocks.extend(reader.blocks());
        // An end without a start would stop the loop above for good.
        if matches!(reader.events.peek(), Some((Event::End(_), _))) {
            reader.events.next();
        }
    }
    Document { blocks }
}

/// The name GitHub gives a heading in links.
pub fn anchor(heading: &str) -> String {
    heading.trim().to_lowercase().chars().filter_map(|c| if c == ' ' { Some('-') } else { (c.is_alphanumeric() || c == '-' || c == '_').then_some(c) }).collect()
}

pub type OpenLink = Rc<dyn Fn(&str, &mut Window, &mut App)>;
pub type Tick = Rc<dyn Fn(Range<usize>, bool, &mut Window, &mut App)>;

/// How a document is drawn: compact in cards and messages, roomy in the preview.
#[derive(Clone)]
pub struct Drawing {
    pub folder: Option<PathBuf>,
    pub open: OpenLink,
    pub tick: Option<Tick>,
    pub large: bool,
}

impl Default for Drawing {
    fn default() -> Self {
        Self { folder: None, open: Rc::new(|url, _, cx| if url.contains("://") { cx.open_url(url) }), tick: None, large: false }
    }
}

/// Short Markdown inside something else.
pub fn render(text: &str, cx: &App) -> Div {
    render_with(text, None, cx)
}

/// With languages at hand, code in it is coloured.
pub fn render_with(text: &str, packs: Option<&Registry>, cx: &App) -> Div {
    let drawing = Drawing::default();
    let blocks = parse(text, packs).blocks;
    div().flex().flex_col().gap(px(8.)).line_height(relative(1.5)).children(blocks.into_iter().enumerate().map(|(i, (_, b))| block(&b, &format!("md{i}"), &drawing, cx)))
}

fn line(content: &Line, id: &str, drawing: &Drawing, cx: &App) -> AnyElement {
    let theme = Theme::of(cx);
    let runs = content.looks.iter().map(|(range, look)| {
        let mut style = HighlightStyle::default();
        if look.strong {
            style.font_weight = Some(FontWeight::SEMIBOLD);
        }
        if look.emphasis {
            style.font_style = Some(FontStyle::Italic);
        }
        if look.strike {
            style.strikethrough = Some(StrikethroughStyle { thickness: px(1.), color: None });
        }
        if look.code {
            (style.color, style.background_color) = (Some(if look.link { theme.accent } else { theme.code(Style::String) }), Some(theme.hover));
        }
        if look.link {
            style.color = Some(theme.accent);
        }
        (range.clone(), style)
    });
    let text = StyledText::new(content.text.clone()).with_highlights(runs);
    if content.links.is_empty() {
        return text.into_any_element();
    }
    let (ranges, urls): (Vec<_>, Vec<_>) = content.links.iter().cloned().unzip();
    let open = drawing.open.clone();
    div().cursor_pointer().child(InteractiveText::new(SharedString::from(id.to_string()), text).on_click(ranges, move |i, window, cx| open(&urls[i], window, cx))).into_any_element()
}

pub fn block(b: &Block, id: &str, drawing: &Drawing, cx: &App) -> AnyElement {
    let theme = Theme::of(cx).clone();
    let large = drawing.large;
    let inner = |blocks: &[Block], gap: f32| div().flex().flex_col().gap(px(gap)).children(blocks.iter().enumerate().map(|(i, b)| block(b, &format!("{id}.{i}"), drawing, cx)).collect::<Vec<_>>());
    match b {
        Block::Heading(level, text) => {
            let size = if large { [27., 21., 17.5, 15.5, 14.5, 14.][(*level as usize).clamp(1, 6) - 1] } else { 14. };
            div()
                .text_size(px(size))
                .line_height(relative(1.3))
                .font_weight(FontWeight::SEMIBOLD)
                .when(large, |d| d.pt(px(if *level == 1 { 6. } else { 14. })))
                .when(large && *level <= 2, |d| d.pb(px(7.)).border_b_1().border_color(theme.border))
                .child(line(text, id, drawing, cx))
                .into_any_element()
        }
        Block::Paragraph(text) => div().child(line(text, id, drawing, cx)).into_any_element(),
        Block::Code { language, text, colors } => {
            let mut at = 0;
            let rows = text.split_inclusive('\n').map(|l| {
                let range = at..at + l.trim_end_matches('\n').len();
                at += l.len();
                div().min_h(px(18.)).whitespace_nowrap().child(crate::diff::code_line(text, range, colors, &[], theme.hover, &theme))
            });
            let rows: Vec<_> = rows.collect();
            let copy = text.clone();
            div()
                .id(SharedString::from(id.to_string()))
                .group("code")
                .relative()
                .px(px(12.))
                .py(px(9.))
                .rounded(px(8.))
                .bg(theme.hover)
                .font_family(CODE_FONT)
                .text_size(px(12.))
                .line_height(px(18.))
                .overflow_x_scroll()
                .children(rows)
                .when(large, |d| {
                    d.child(
                        div()
                            .id(SharedString::from(format!("{id}-copy")))
                            .absolute()
                            .top(px(6.))
                            .right(px(8.))
                            .px(px(6.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .font_family(crate::assets::UI_FONT)
                            .text_size(px(11.))
                            .text_color(theme.faint)
                            .hover(|s| s.text_color(theme.text))
                            .child(if language.is_empty() { "Copy".to_string() } else { format!("{language}  Copy") })
                            .on_click(move |_, _, cx| cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(copy.clone()))),
                    )
                })
                .into_any_element()
        }
        Block::List(first, items) => {
            let rows = items.iter().enumerate().map(|(i, item)| {
                let marker = match (&item.task, first) {
                    (Some((on, range)), _) => {
                        let (on, range, tick) = (*on, range.clone(), drawing.tick.clone());
                        let base = checkbox(SharedString::from(format!("{id}-tick-{i}")), on, cx);
                        div().pt(px(if large { 4. } else { 2. })).child(base.when_some(tick, |d, tick| d.on_click(move |_, window, cx| tick(range.clone(), !on, window, cx)))).into_any_element()
                    }
                    (None, Some(first)) => div().min_w(px(16.)).text_right().text_color(theme.muted).child(format!("{}.", first + i as u64)).into_any_element(),
                    (None, None) => div().text_color(theme.muted).child("•").into_any_element(),
                };
                let done = item.task.as_ref().is_some_and(|t| t.0);
                div().flex().gap(px(9.)).child(div().flex_none().child(marker)).child(
                    div().flex_1().min_w(px(0.)).when(done, |d| d.text_color(theme.muted)).flex().flex_col().gap(px(4.)).children(item.blocks.iter().enumerate().map(|(k, b)| block(b, &format!("{id}.{i}.{k}"), drawing, cx)).collect::<Vec<_>>()),
                )
            });
            div().pl(px(4.)).flex().flex_col().gap(px(if large { 5. } else { 3. })).children(rows.collect::<Vec<_>>()).into_any_element()
        }
        Block::Quote(kind, blocks) => {
            let named = kind.map(|k| match k {
                BlockQuoteKind::Note => ("Note", theme.changed),
                BlockQuoteKind::Tip => ("Tip", theme.added),
                BlockQuoteKind::Important => ("Important", theme.accent),
                BlockQuoteKind::Warning => ("Warning", theme.warning),
                BlockQuoteKind::Caution => ("Caution", theme.error),
            });
            let color = named.map_or(theme.border, |n| n.1);
            div()
                .pl(px(13.))
                .py(px(2.))
                .border_l_2()
                .border_color(color)
                .when(named.is_none(), |d| d.text_color(theme.muted))
                .children(named.map(|(name, color)| div().pb(px(3.)).font_weight(FontWeight::SEMIBOLD).text_color(color).child(name)))
                .child(inner(blocks, 8.))
                .into_any_element()
        }
        Block::Table(align, rows) => {
            let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
            // Each column's share follows its longest cell, within reason.
            let widths: Vec<f32> = (0..columns).map(|c| rows.iter().filter_map(|r| r.get(c)).map(|l| l.text.chars().count()).max().unwrap_or(1).clamp(4, 46) as f32).collect();
            let total: f32 = widths.iter().sum::<f32>().max(1.);
            let rows = rows.iter().enumerate().map(|(r, row)| {
                let cells = (0..columns).map(|c| {
                    let text = row.get(c).cloned().unwrap_or_default();
                    div()
                        .flex_basis(relative(widths[c] / total))
                        .flex_grow(1.)
                        .min_w(px(0.))
                        .px(px(10.))
                        .py(px(6.))
                        .when(c > 0, |d| d.border_l_1().border_color(theme.border))
                        .when(align.get(c) == Some(&Alignment::Right), |d| d.text_right())
                        .when(align.get(c) == Some(&Alignment::Center), |d| d.text_center())
                        .child(line(&text, &format!("{id}.{r}.{c}"), drawing, cx))
                });
                div().flex().when(r == 0, |d| d.bg(theme.hover).font_weight(FontWeight::SEMIBOLD)).when(r > 0, |d| d.border_t_1().border_color(theme.border)).children(cells.collect::<Vec<_>>())
            });
            div().border_1().border_color(theme.border).rounded(px(8.)).overflow_hidden().children(rows.collect::<Vec<_>>()).into_any_element()
        }
        Block::Image { source, alt } => {
            let local = (!source.contains("://")).then(|| drawing.folder.as_ref().map(|f| f.join(source.split(['#', '?']).next().unwrap_or(source)))).flatten().filter(|p| p.is_file());
            match local {
                Some(path) => img(path).max_w(relative(1.)).object_fit(ObjectFit::ScaleDown).rounded(px(6.)).into_any_element(),
                None => {
                    let (open, url) = (drawing.open.clone(), source.clone());
                    let label = if alt.is_empty() { source.clone() } else { alt.clone() };
                    div()
                        .id(SharedString::from(id.to_string()))
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .text_color(theme.muted)
                        .cursor_pointer()
                        .child(crate::ui::small_icon("file", theme.faint))
                        .child(label)
                        .on_click(move |_, window, cx| open(&url, window, cx))
                        .into_any_element()
                }
            }
        }
        Block::Rule => div().my(px(4.)).h(px(1.)).w_full().bg(theme.border).into_any_element(),
    }
}

/// Resolves a link in a document: a web address, a heading here, or a file with an optional heading.
pub enum Target {
    Web(String),
    Heading(String),
    File(PathBuf, Option<String>),
}

pub fn target(url: &str, folder: Option<&Path>) -> Target {
    if url.contains("://") || url.starts_with("mailto:") {
        return Target::Web(url.into());
    }
    let (path, heading) = url.split_once('#').map_or((url, None), |(p, h)| (p, Some(h.to_string())));
    match (path.is_empty(), heading) {
        (true, Some(h)) => Target::Heading(h),
        (_, heading) => Target::File(folder.unwrap_or(Path::new("/")).join(path.trim_start_matches("./").replace("%20", " ")), heading),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn reads_every_kind_of_block() {
        let text = "---\nt: 1\n---\n# One `two`\n\nHi **there** [link](a.md#x) ![pic](p.png)\n\n- [ ] do\n- [x] done\n\n  more\n\n1. a\n   - b\n\n> [!NOTE]\n> careful\n\n| a | b |\n|:-:|--:|\n| 1 | 2 |\n\n```go\nx := 1\n```\n\n---\n<div>raw</div>\n\nend\n";
        let d = parse(text, None);
        let kinds: Vec<&str> = d.blocks.iter().map(|b| match &b.1 {
            Block::Heading(..) => "heading", Block::Paragraph(_) => "paragraph", Block::Code { .. } => "code", Block::List(..) => "list",
            Block::Quote(..) => "quote", Block::Table(..) => "table", Block::Image { .. } => "image", Block::Rule => "rule",
        }).collect();
        assert_eq!(kinds, ["heading", "paragraph", "list", "list", "quote", "table", "code", "rule", "paragraph"]);
        let Block::List(None, items) = &d.blocks[2].1 else { panic!() };
        let marks: Vec<_> = items.iter().map(|i| i.task.clone().map(|t| (t.0, &text[t.1]))).collect();
        assert_eq!(marks, [Some((false, "[ ]")), Some((true, "[x]"))]);
        let Block::Table(_, rows) = &d.blocks[5].1 else { panic!() };
        assert_eq!((rows.len(), rows[1][1].text.as_str()), (2, "2"));
        assert_eq!(anchor("What's *new*, 2026?"), "whats-new-2026");
        assert!(matches!(target("docs/a%20b.md#top", Some(Path::new("/p"))), Target::File(p, Some(h)) if p == Path::new("/p/docs/a b.md") && h == "top"));
    }
}
