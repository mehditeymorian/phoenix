//! One popup for every "type to choose" moment: Find Anything, recent files, file structure,
//! branches, quick fixes, run configurations.
use crate::assets::CODE_FONT;
use crate::editor::{self, Editor, EditorEvent};
use crate::theme::Theme;
use crate::ui::{BUTTONS, matched_text, popup};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use std::ops::Range;
use std::rc::Rc;

actions!(picker, [NextTab, PreviousTab]);

pub type Choose = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(Clone)]
pub struct Item {
    pub icon: Rc<dyn Fn(&App) -> AnyElement>,
    pub label: String,
    pub positions: Vec<usize>,
    pub detail: String,
    pub right: String,
    pub mono: bool,
    pub choose: Choose,
}

/// Produces items for (tab, query). Runs on every keystroke; slow work belongs in the returned task.
pub type Source = Rc<dyn Fn(usize, String, &mut Window, &mut App) -> Task<Vec<Item>>>;

pub struct Picker {
    pub query: Entity<Editor>,
    pub title: SharedString,
    tabs: Vec<SharedString>,
    tab: usize,
    source: Source,
    items: Vec<Item>,
    selected: usize,
    list: UniformListScrollHandle,
    width: Pixels,
    empty: SharedString,
    loading: bool,
    search: Task<()>,
    _subscription: Subscription,
}

pub struct Dismissed;
impl EventEmitter<Dismissed> for Picker {}

impl Focusable for Picker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.query.read(cx).focus.clone()
    }
}

const ROW: f32 = 30.;

impl Picker {
    pub fn new(title: impl Into<SharedString>, placeholder: &str, tabs: Vec<&str>, tab: usize, initial: &str, width: f32, source: Source, window: &mut Window, cx: &mut App) -> Entity<Self> {
        let query = Editor::field(placeholder.to_string(), window, cx);
        if !initial.is_empty() {
            query.update(cx, |q, cx| q.set_value(initial, cx));
        }
        let title = title.into();
        let picker = cx.new(|cx| {
            let subscription = cx.subscribe_in(&query, window, |this: &mut Self, _, event, window, cx| match event {
                EditorEvent::Changed => this.refresh(window, cx),
                EditorEvent::Confirm => this.confirm(window, cx),
                EditorEvent::Cancelled => cx.emit(Dismissed),
                _ => {}
            });
            Self {
                query,
                title,
                tabs: tabs.into_iter().map(|t| t.to_string().into()).collect(),
                tab,
                source,
                items: Vec::new(),
                selected: 0,
                list: UniformListScrollHandle::new(),
                width: px(width),
                empty: "Nothing found".into(),
                loading: true,
                search: Task::ready(()),
                _subscription: subscription,
            }
        });
        picker.update(cx, |p, cx| p.refresh(window, cx));
        picker
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.query.read(cx).text(cx);
        let task = (self.source)(self.tab, query, window, cx);
        self.loading = true;
        self.search = cx.spawn(async move |this, cx| {
            let items = task.await;
            let _ = this.update(cx, |this, cx| {
                this.items = items;
                this.loading = false;
                this.selected = 0;
                this.list.scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            });
        });
    }

    fn move_by(&mut self, delta: isize, cx: &mut Context<Self>) {
        if !self.items.is_empty() {
            self.selected = (self.selected as isize + delta).rem_euclid(self.items.len() as isize) as usize;
            self.list.scroll_to_item(self.selected, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = self.items.get(self.selected).cloned() {
            cx.emit(Dismissed);
            window.defer(cx, move |window, cx| (item.choose)(window, cx));
        }
    }

    pub fn cycle_tab(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() > 1 {
            self.tab = (self.tab as isize + delta).rem_euclid(self.tabs.len() as isize) as usize;
            self.refresh(window, cx);
        }
    }
}

impl Render for Picker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let count = self.items.len();
        let tabs = self.tabs.iter().enumerate().map(|(i, name)| {
            let on = i == self.tab;
            div()
                .id(("tab", i))
                .px(px(10.))
                .h(px(26.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(13.))
                .text_color(if on { theme.text } else { theme.muted })
                .when(on, |d| d.bg(theme.selected).font_weight(FontWeight::MEDIUM))
                .child(name.clone())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.tab = i;
                    this.refresh(window, cx);
                    let focus = this.query.read(cx).focus.clone();
                    window.focus(&focus, cx);
                }))
        });
        let header = div()
            .h(px(40.))
            .pl(px(10.))
            .pr(px(BUTTONS))
            .flex()
            .items_center()
            .gap(px(2.))
            .when(!self.title.is_empty(), |d| d.child(div().min_w(px(0.)).truncate().px(px(6.)).text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child(self.title.clone())))
            .children(tabs);
        let search = div()
            .h(px(42.))
            .pl(px(16.))
            .pr(px(if self.title.is_empty() && self.tabs.is_empty() { BUTTONS } else { 16. }))
            .flex()
            .items_center()
            .gap(px(10.))
            .border_y_1()
            .border_color(theme.border)
            .child(crate::ui::icon("search", theme.muted))
            .child(div().flex_1().child(self.query.clone()));
        let list = uniform_list(
            "items",
            count,
            cx.processor(|this, range: Range<usize>, _, cx| {
                let theme = Theme::of(cx).clone();
                range
                    .filter(|i| *i < this.items.len())
                    .map(|i| {
                        let item = this.items[i].clone();
                        let on = i == this.selected;
                        div()
                            .id(i)
                            .h(px(ROW))
                            .w_full()
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .gap(px(9.))
                            .rounded(px(6.))
                            .when(on, |d| d.bg(theme.selected))
                            .when(!on, |d| d.hover(|s| s.bg(theme.hover)))
                            .cursor_pointer()
                            .text_size(px(13.))
                            .child((item.icon)(cx))
                            .child(
                                div()
                                    .flex_shrink_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .when(item.mono, |d| d.font_family(CODE_FONT).text_size(px(12.5)))
                                    .child(matched_text(&item.label, &item.positions, cx)),
                            )
                            .child(div().flex_1().min_w(px(0.)).truncate().text_size(px(12.)).text_color(theme.muted).child(item.detail.clone()))
                            .when(!item.right.is_empty(), |d| {
                                d.child(div().flex_none().max_w(px(300.)).truncate().text_size(px(12.)).text_color(theme.faint).child(item.right.clone()))
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.selected = i;
                                this.confirm(window, cx);
                            }))
                            .into_any_element()
                    })
                    .collect()
            }),
        ).px(px(6.))
        .track_scroll(&self.list)
        .h(px(ROW * count.clamp(1, 14) as f32));
        let body = if count == 0 {
            let text = if self.loading { "Searching…".into() } else { self.empty.clone() };
            div().h(px(70.)).flex().items_center().justify_center().text_size(px(13.)).text_color(theme.muted).child(text).into_any_element()
        } else {
            div().py(px(6.)).child(list).into_any_element()
        };
        popup(cx)
            .w(self.width)
            .flex()
            .flex_col()
            .key_context("Picker")
            .on_action(cx.listener(|this, _: &editor::Up, _, cx| this.move_by(-1, cx)))
            .on_action(cx.listener(|this, _: &editor::Down, _, cx| this.move_by(1, cx)))
            .on_action(cx.listener(|this, _: &editor::PageUp, _, cx| this.move_by(-10, cx)))
            .on_action(cx.listener(|this, _: &editor::PageDown, _, cx| this.move_by(10, cx)))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| this.cycle_tab(1, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousTab, window, cx| this.cycle_tab(-1, window, cx)))
            .when(!self.tabs.is_empty() || !self.title.is_empty(), |d| d.child(header))
            .child(search)
            .child(body)
    }
}

/// Filters a fixed list as you type.
pub fn fixed(items: Vec<Item>) -> Source {
    let items = Rc::new(items);
    Rc::new(move |_, query, _, _| {
        let mut found: Vec<(i32, usize, Item)> = items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| {
                let (score, positions) = phoenix_core::fuzzy::matches(query.trim(), &item.label).or_else(|| {
                    // Several words match in any order.
                    let words: Vec<&str> = query.split_whitespace().collect();
                    let text = item.label.to_lowercase();
                    (words.len() > 1 && words.iter().all(|w| text.contains(&w.to_lowercase()))).then_some((100, Vec::new()))
                })?;
                Some((score, i, Item { positions, ..item.clone() }))
            })
            .collect();
        if !query.trim().is_empty() {
            found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        }
        Task::ready(found.into_iter().map(|(_, _, item)| item).collect())
    })
}
