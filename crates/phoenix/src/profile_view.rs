//! Shows where a program spent its time or memory: a flame graph, and a table of functions.
use crate::assets::{CODE_FONT, UI_FONT};
use crate::editor::{Editor, EditorEvent};
use crate::panels::list_row;
use crate::theme::Theme;
use crate::ui::*;
use crate::workspace::Workspace;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use phoenix_core::profile::{self, Block, Profile, Row};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

const HEIGHT: f32 = 21.;

pub struct ProfileView {
    sets: Vec<(String, Rc<Profile>)>,
    set: usize,
    measure: usize,
    blocks: Rc<Vec<Block>>,
    rows: Rc<Vec<Row>>,
    total: i64,
    /// The block that fills the width.
    zoom: Option<usize>,
    hover: Option<usize>,
    by_total: bool,
    filter: Entity<Editor>,
    scroll: f32,
    bounds: Rc<std::cell::Cell<Bounds<Pixels>>>,
    workspace: WeakEntity<Workspace>,
    pub focus: FocusHandle,
}

impl ProfileView {
    pub fn new(sets: Vec<(String, Profile)>, workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = Editor::field("Find a function", window, cx);
        cx.subscribe(&filter, |_, _, event, cx| if matches!(event, EditorEvent::Changed) { cx.notify() }).detach();
        let sets: Vec<(String, Rc<Profile>)> = sets.into_iter().map(|(n, p)| (n, Rc::new(p))).collect();
        let mut this = Self { sets, set: 0, measure: 0, blocks: Rc::default(), rows: Rc::default(), total: 0, zoom: None, hover: None, by_total: false, filter, scroll: 0., bounds: Rc::default(), workspace, focus: cx.focus_handle() };
        this.measure = this.sets[0].1.best();
        this.work_out(cx);
        this
    }

    fn profile(&self) -> &Rc<Profile> {
        &self.sets[self.set].1
    }

    fn work_out(&mut self, cx: &mut Context<Self>) {
        let profile = self.profile().clone();
        self.total = profile.total(self.measure);
        self.blocks = Rc::new(profile.blocks(self.measure));
        let mut rows = profile.rows(self.measure);
        if self.by_total {
            rows.sort_by_key(|r| std::cmp::Reverse(r.total));
        }
        self.rows = Rc::new(rows);
        (self.zoom, self.hover, self.scroll) = (None, None, 0.);
        self.mark_lines(cx);
        cx.notify();
    }

    /// Writes each line's cost beside it in open editors.
    fn mark_lines(&self, cx: &mut Context<Self>) {
        let (profile, measure, weak) = (self.profile().clone(), self.measure, self.workspace.clone());
        cx.defer(move |cx| {
            let _ = weak.update(cx, |w, cx| w.show_costs(Some((profile, measure)), cx));
        });
    }

    fn unit(&self) -> &str {
        self.profile().measures.get(self.measure).map_or("", |m| m.unit.as_str())
    }

    fn share(&self, value: i64) -> String {
        format!("{:.1}%", value as f64 / self.total.max(1) as f64 * 100.)
    }

    fn open(&self, function: u32, window: &mut Window, cx: &mut Context<Self>) {
        let f = self.profile().functions[function as usize].clone();
        let (path, line) = (PathBuf::from(&f.file), f.line.max(1));
        let _ = self.workspace.update(cx, |w, cx| {
            if path.is_file() {
                w.open_path(&path, Some(phoenix_core::lsp::Position { line: line - 1, column: 0 }), false, window, cx)
            } else {
                w.go_to_named(&f.name, window, cx)
            }
        });
    }

    /// The part of the graph on screen: where it starts and how much it spans.
    fn span(&self) -> (i64, i64, usize) {
        self.zoom.and_then(|z| self.blocks.get(z)).map_or((0, self.total.max(1), 0), |b| (b.start, b.total.max(1), b.depth))
    }

    fn block_at(&self, position: Point<Pixels>) -> Option<usize> {
        let bounds = self.bounds.get();
        let depth = ((f32::from(position.y - bounds.top()) + self.scroll) / HEIGHT).floor();
        let (start, span, _) = self.span();
        let at = start + (f64::from(f32::from(position.x - bounds.left())) / f64::from(f32::from(bounds.size.width).max(1.)) * span as f64) as i64;
        self.blocks.iter().position(|b| b.depth as f32 == depth && b.start <= at && at < b.start + b.total)
    }

    fn graph(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (blocks, profile, shared) = (self.blocks.clone(), self.profile().clone(), self.bounds.clone());
        let ((start, span, base), scroll, hover, theme) = (self.span(), self.scroll, self.hover, theme.clone());
        let filter = self.filter.read(cx).text(cx).to_lowercase();
        // Packages keep one colour each, so a library is easy to spot across the graph.
        let warm = |name: &str| {
            let package = name.rsplit_once('/').map_or(name, |n| n.1).split(['.', ':']).next().unwrap_or(name);
            let hash = package.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
            let hue = 0.02 + (hash % 100) as f32 / 100. * 0.13;
            hsla(hue, if theme.dark { 0.55 } else { 0.75 }, if theme.dark { 0.42 } else { 0.74 }, 1.)
        };
        let colors: Vec<Hsla> = profile.functions.iter().map(|f| warm(&f.name)).collect();
        canvas(
            move |bounds, _, _| shared.set(bounds),
            move |bounds, _, window, cx| {
                let width = f64::from(f32::from(bounds.size.width));
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    for (i, b) in blocks.iter().enumerate() {
                        let inside = b.start < start + span && b.start + b.total > start;
                        let top = b.depth as f32 * HEIGHT - scroll;
                        if !inside || top > f32::from(bounds.size.height) || top < -HEIGHT {
                            continue;
                        }
                        let from = ((b.start - start) as f64 / span as f64 * width).max(0.);
                        let to = ((b.start + b.total - start) as f64 / span as f64 * width).min(width);
                        // Slivers cannot be read or clicked.
                        if to - from < 0.7 {
                            continue;
                        }
                        let name = &profile.functions[b.function as usize].name;
                        let found = !filter.is_empty() && name.to_lowercase().contains(&filter);
                        let mut color = colors[b.function as usize];
                        if b.depth < base {
                            color = color.opacity(0.45);
                        }
                        if !filter.is_empty() && !found {
                            color = color.opacity(0.25);
                        }
                        let place = Bounds::new(point(bounds.left() + px(from as f32), bounds.top() + px(top)), size(px((to - from) as f32 - 1.), px(HEIGHT - 1.)));
                        let edge = if hover == Some(i) || found { px(1.5) } else { px(0.) };
                        window.paint_quad(quad(place, px(3.), color, edge, theme.text, BorderStyle::Solid));
                        if to - from > 34. {
                            let shown = name.rsplit('/').next().unwrap_or(name);
                            let fits = ((to - from - 10.) / 6.3) as usize;
                            let text: String = if shown.chars().count() > fits { shown.chars().take(fits.saturating_sub(1)).chain(['…']).collect() } else { shown.to_string() };
                            let ink = if theme.dark { gpui::white().opacity(0.95) } else { gpui::black().opacity(0.85) };
                            let run = TextRun { len: text.len(), font: font(UI_FONT), color: ink, background_color: None, underline: None, strikethrough: None };
                            let line = window.text_system().shape_line(text.into(), px(11.5), &[run], None);
                            let _ = line.paint(place.origin + point(px(5.), px(1.)), px(HEIGHT - 2.), TextAlign::Left, None, window, cx);
                        }
                    }
                });
            },
        )
        .size_full()
    }
}

impl Render for ProfileView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let unit = self.unit().to_string();
        let alone = self.sets.len() == 1;
        let choices: Vec<(usize, usize, String)> = self
            .sets
            .iter()
            .enumerate()
            .flat_map(|(s, (name, p))| {
                let words = |m: &str| match m {
                    "cpu" | "time" => "CPU time".to_string(),
                    "alloc_space" => "Allocated".into(),
                    "alloc_objects" => "Allocations".into(),
                    "inuse_space" => "In use".into(),
                    "inuse_objects" => "Objects in use".into(),
                    "samples" => "Samples".into(),
                    other => other.replace('_', " "),
                };
                // The raw number of samples says nothing the time does not.
                let skip = p.measures.len() > 1;
                p.measures.iter().enumerate().filter(move |(_, m)| !(skip && m.name == "samples")).map(move |(i, m)| (s, i, if alone || name == "Time" || name == "Memory" { words(&m.name) } else { format!("{name} {}", words(&m.name)) })).collect::<Vec<_>>()
            })
            .collect();
        let tabs = choices.into_iter().enumerate().map(|(i, (set, measure, label))| {
            let on = (set, measure) == (self.set, self.measure);
            div()
                .id(("measure", i))
                .h(px(25.))
                .px(px(9.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(12.5))
                .when(on, |d| d.bg(theme.selected))
                .when(!on, |d| d.text_color(theme.muted).hover(|s| s.bg(theme.hover)))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    (this.set, this.measure) = (set, measure);
                    this.work_out(cx);
                }))
        });
        let head = div()
            .h(px(38.))
            .flex_none()
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(3.))
            .border_b_1()
            .border_color(theme.border)
            .children(tabs.collect::<Vec<_>>())
            .child(div().px(px(8.)).text_size(px(12.)).text_color(theme.muted).child(format!("{} in all", profile::show(self.total, &unit))))
            .child(div().flex_1())
            .when(self.zoom.is_some(), |d| {
                d.child(button("whole", "Whole graph", false, cx).h(px(25.)).on_click(cx.listener(|this, _, _, cx| {
                    this.zoom = None;
                    cx.notify();
                })))
            })
            .child(div().w(px(200.)).h(px(26.)).px(px(8.)).flex().items_center().gap(px(6.)).rounded(px(6.)).border_1().border_color(theme.border).child(small_icon("search", theme.faint)).child(div().flex_1().min_w(px(0.)).child(self.filter.clone())));
        let told = self.hover.or(self.zoom).and_then(|i| self.blocks.get(i)).map(|b| {
            let f = &self.profile().functions[b.function as usize];
            (f.name.clone(), format!("{} ({}) with what it calls, {} by itself", profile::show(b.total, &unit), self.share(b.total), profile::show(b.own, &unit)))
        });
        let (name, detail) = told.unwrap_or(("Click a block to look closer, double-click to open its code.".into(), String::new()));
        let foot = div().h(px(28.)).flex_none().px(px(12.)).flex().items_center().gap(px(10.)).border_y_1().border_color(theme.border).text_size(px(12.)).child(div().min_w(px(0.)).truncate().child(name)).child(div().flex_none().text_color(theme.muted).child(detail));
        let graph = div()
            .id("flame")
            .flex_1()
            .min_h(px(0.))
            .px(px(8.))
            .pt(px(8.))
            .cursor_pointer()
            .child(self.graph(&theme, cx))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                let at = this.block_at(event.position);
                if at != this.hover {
                    this.hover = at;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                let Some(at) = this.block_at(event.position()) else { return };
                if event.click_count() == 2 {
                    let function = this.blocks[at].function;
                    return this.open(function, window, cx);
                }
                this.zoom = Some(at).filter(|a| this.zoom != Some(*a));
                cx.notify();
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                let deepest = this.blocks.iter().map(|b| b.depth).max().unwrap_or(0) as f32;
                let room = ((deepest + 2.) * HEIGHT - f32::from(this.bounds.get().size.height)).max(0.);
                this.scroll = (this.scroll - f32::from(event.delta.pixel_delta(px(HEIGHT), window.viewport_size()).y)).clamp(0., room);
                cx.notify();
            }));
        let filter = self.filter.read(cx).text(cx).to_lowercase();
        let rows: Vec<Row> = self.rows.iter().filter(|r| filter.is_empty() || self.profile().functions[r.function as usize].name.to_lowercase().contains(&filter)).cloned().collect();
        let column = |label: &'static str, on: bool, by_total: bool, cx: &mut Context<Self>| {
            div().id(label).w(px(120.)).flex_none().text_right().cursor_pointer().text_color(if on { theme.accent } else { theme.muted }).child(label).on_click(cx.listener(move |this, _, _, cx| {
                this.by_total = by_total;
                this.work_out(cx);
            }))
        };
        let titles = div()
            .h(px(28.))
            .flex_none()
            .px(px(14.))
            .flex()
            .items_center()
            .gap(px(12.))
            .text_size(px(12.))
            .child(div().flex_1().text_color(theme.muted).child("Function"))
            .child(column("By itself", !self.by_total, false, cx))
            .child(column("With calls", self.by_total, true, cx));
        let count = rows.len();
        let table = uniform_list(
            "functions",
            count,
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let theme = Theme::of(cx).clone();
                let unit = this.unit().to_string();
                range
                    .map(|i| {
                        let r = rows[i].clone();
                        let f = &this.profile().functions[r.function as usize];
                        let place = f.file.rsplit('/').next().unwrap_or_default().to_string();
                        let cell = |value: i64| {
                            let share = value as f32 / this.total.max(1) as f32;
                            div().w(px(120.)).flex_none().relative().h_full().flex().items_center().justify_end().child(div().absolute().right_0().top(px(4.)).bottom(px(4.)).w(relative(share.clamp(0., 1.))).rounded(px(3.)).bg(theme.accent.opacity(0.18))).child(div().pr(px(5.)).child(format!("{}  {}", profile::show(value, &unit), this.share(value))))
                        };
                        list_row(i, false, cx)
                            .gap(px(12.))
                            .font_family(CODE_FONT)
                            .text_size(px(12.))
                            .child(div().flex_1().min_w(px(0.)).flex().gap(px(8.)).child(div().truncate().child(f.name.clone())).child(div().flex_none().text_color(theme.faint).child(place)))
                            .child(cell(r.own))
                            .child(cell(r.total))
                            .on_click(cx.listener(move |this, _, window, cx| this.open(r.function, window, cx)))
                            .into_any_element()
                    })
                    .collect()
            }),
        )
        .px(px(6.))
        .h(relative(0.34))
        .flex_none();
        div().size_full().track_focus(&self.focus).key_context("Profile").flex().flex_col().bg(theme.editor).child(head).child(graph).child(foot).child(titles).child(table)
    }
}
