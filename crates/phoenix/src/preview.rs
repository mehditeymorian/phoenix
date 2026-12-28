//! Views of files as documents rather than text: Markdown beside its source, and pictures.
use crate::buffer::{Buffer, BufferEvent};
use crate::editor::Editor;
use crate::markdown::{self, Block, Document, Drawing, Target};
use crate::project::Project;
use crate::theme::Theme;
use crate::workspace::Workspace;
use gpui::*;
use phoenix_core::lsp::Position;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

/// How a file with a preview is shown.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    Source,
    Both,
    Preview,
}

pub fn has_preview(path: &Path) -> bool {
    matches!(path.extension().and_then(|e| e.to_str()).map(str::to_lowercase).as_deref(), Some("md" | "markdown" | "mdx" | "svg" | "csv" | "tsv"))
}

pub fn is_picture(path: &Path) -> bool {
    matches!(path.extension().and_then(|e| e.to_str()).map(str::to_lowercase).as_deref(), Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "tiff"))
}

pub struct Preview {
    buffer: Entity<Buffer>,
    project: Entity<Project>,
    workspace: WeakEntity<Workspace>,
    path: PathBuf,
    document: Rc<Document>,
    list: ListState,
    pub shown: Shown,
    /// Tables of comma separated values have a view of their own.
    table: Option<Entity<crate::database::view::CsvView>>,
    waiting: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl Preview {
    pub fn new(editor: &Entity<Editor>, project: Entity<Project>, workspace: WeakEntity<Workspace>, shown: Shown, cx: &mut Context<Self>) -> Self {
        let buffer = editor.read(cx).buffer.clone();
        let subscriptions = vec![
            cx.subscribe(&buffer, |this: &mut Self, _, event, cx| {
                if matches!(event, BufferEvent::Edited(_)) {
                    this.waiting = cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(Duration::from_millis(60)).await;
                        let _ = this.update(cx, |this, cx| this.read(cx));
                    });
                }
            }),
            // Moving in the source brings the same place into view.
            cx.subscribe(editor, |this: &mut Self, editor, event, cx| {
                if matches!(event, crate::editor::EditorEvent::Moved) && this.shown == Shown::Both {
                    this.reveal(editor.read(cx).head(), cx);
                }
            }),
        ];
        let path = buffer.read(cx).path.clone().unwrap_or_default();
        let is_table = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("csv") || e.eq_ignore_ascii_case("tsv"));
        let table = is_table.then(|| cx.new(|cx| crate::database::view::CsvView::new(buffer.clone(), cx)));
        let list = ListState::new(0, ListAlignment::Top, px(400.));
        let mut this = Self { buffer, project, workspace, path, document: Rc::new(Document { blocks: Vec::new() }), list, shown, table, waiting: Task::ready(()), _subscriptions: subscriptions };
        this.read(cx);
        this
    }

    fn is_svg(&self) -> bool {
        self.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg"))
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        if !self.is_svg() && self.table.is_none() {
            let packs = self.project.read(cx).packs.clone();
            let document = markdown::parse(self.buffer.read(cx).text(), Some(&packs));
            let at = self.list.logical_scroll_top();
            self.list.reset(document.blocks.len());
            self.list.scroll_to(at);
            self.document = Rc::new(document);
        }
        cx.notify();
    }

    fn reveal(&mut self, offset: usize, cx: &mut Context<Self>) {
        if let Some(at) = self.document.blocks.iter().rposition(|b| b.0.start <= offset) {
            self.list.scroll_to_reveal_item(at);
            cx.notify();
        }
    }

    fn follow(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        let place = |document: &Document, heading: &str| document.blocks.iter().position(|b| matches!(&b.1, Block::Heading(_, t) if markdown::anchor(&t.text) == heading.to_lowercase()));
        match markdown::target(url, self.path.parent()) {
            Target::Web(url) => cx.open_url(&url),
            Target::Heading(name) => {
                if let Some(at) = place(&self.document, &name) {
                    self.list.scroll_to(ListOffset { item_ix: at, offset_in_item: px(0.) });
                    cx.notify();
                }
            }
            Target::File(path, heading) => {
                // `#L42` is a line, as on GitHub.
                let line = heading.as_ref().and_then(|h| h.strip_prefix('L')?.split('-').next()?.parse::<u32>().ok());
                let at = line.map(|l| Position { line: l.saturating_sub(1), column: 0 });
                let _ = self.workspace.update(cx, |w, cx| {
                    if path.is_file() { w.open_path(&path, at, true, window, cx) } else { w.show_toast(format!("{} does not exist", path.display()), true, cx) }
                });
            }
        }
    }
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        if let Some(table) = &self.table {
            return div().size_full().child(table.clone());
        }
        if self.is_svg() {
            let image = Image::from_bytes(ImageFormat::SVG, self.buffer.read(cx).text().as_bytes().to_vec());
            return div().size_full().p(px(24.)).flex().items_center().justify_center().bg(theme.editor).child(img(std::sync::Arc::new(image)).max_w(relative(1.)).max_h(relative(1.)).object_fit(ObjectFit::Contain));
        }
        let weak = cx.entity().downgrade();
        let open = {
            let weak = weak.clone();
            Rc::new(move |url: &str, window: &mut Window, cx: &mut App| {
                let _ = weak.update(cx, |this, cx| this.follow(url, window, cx));
            })
        };
        let tick = Rc::new(move |range: std::ops::Range<usize>, on: bool, _: &mut Window, cx: &mut App| {
            let _ = weak.update(cx, |this, cx| this.buffer.update(cx, |b, cx| b.edit(vec![(range, if on { "[x]" } else { "[ ]" }.into())], &[], false, cx)));
        });
        let drawing = Drawing { folder: self.path.parent().map(Path::to_path_buf), open, tick: Some(tick), large: true };
        let (document, count) = (self.document.clone(), self.document.blocks.len());
        let blocks = list(self.list.clone(), move |i, _, cx| {
            let Some((_, block)) = document.blocks.get(i) else { return div().into_any_element() };
            div()
                .w_full()
                .flex()
                .justify_center()
                .child(div().w_full().max_w(px(820.)).px(px(28.)).pt(px(if i == 0 { 22. } else { 6. })).pb(px(if i + 1 == count { 60. } else { 6. })).child(markdown::block(block, &format!("p{i}"), &drawing, cx)))
                .into_any_element()
        })
        .size_full();
        div().size_full().bg(theme.editor).text_size(px(14.)).line_height(relative(1.6)).child(blocks)
    }
}

/// A picture in a tab, on a quiet background, with its size.
pub struct Picture {
    path: PathBuf,
    pub focus: FocusHandle,
    note: String,
}

impl Picture {
    pub fn new(path: PathBuf, cx: &mut Context<Self>) -> Self {
        let bytes = std::fs::metadata(&path).map_or(0, |m| m.len());
        Self { path, focus: cx.focus_handle(), note: phoenix_core::usage::format(bytes) }
    }
}

impl Render for Picture {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        div()
            .size_full()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .items_center()
            .child(div().flex_1().min_h(px(0.)).w_full().p(px(24.)).flex().items_center().justify_center().child(img(self.path.clone()).max_w(relative(1.)).max_h(relative(1.)).object_fit(ObjectFit::ScaleDown)))
            .child(div().pb(px(12.)).text_size(px(12.)).text_color(theme.muted).child(self.note.clone()))
    }
}
