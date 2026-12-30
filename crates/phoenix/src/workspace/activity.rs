//! What goes on in the background, as a small bar at the end of the status bar.
use super::*;
use crate::theme::Theme;
use crate::ui::*;
use crate::updates::Updates;
use gpui::prelude::FluentBuilder as _;
use phoenix_core::lsp::Status;
use phoenix_core::progress::Told;
use phoenix_core::usage;
use std::time::Instant;

const WIDTH: f32 = 72.;
/// The part of the bar that moves while nobody can say how far the work is.
const PIECE: f32 = 26.;

/// One thing that goes on.
struct Work {
    told: Told,
    /// It waits for the user to let it go on.
    paused: bool,
    /// What a click does, in words and in code.
    act: Option<(&'static str, Act)>,
}

impl Work {
    fn new(title: String) -> Self {
        Self { told: Told { title, ..Default::default() }, paused: false, act: None }
    }

    fn line(&self) -> String {
        let mut line = self.told.title.clone();
        if let Some(share) = self.told.share {
            line.push_str(&format!(", {:.0}%", (share * 100.).floor()));
        }
        if !self.told.detail.is_empty() {
            line.push_str(&format!(". {}", self.told.detail));
        }
        line
    }
}

/// Moves on its own, in fewer steps than the screen could show, because each one draws the window.
pub struct Slide {
    since: Instant,
    next: Task<()>,
}

impl Slide {
    pub fn new() -> Self {
        Self { since: Instant::now(), next: Task::ready(()) }
    }
}

impl Render for Slide {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Only what is drawn asks for the next step, so nothing runs while the bar is away.
        self.next = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(50)).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        });
        let at = ease_in_out((self.since.elapsed().as_secs_f32() / 1.6).fract());
        div().absolute().top_0().h_full().w(px(PIECE)).left(px((WIDTH + PIECE) * at - PIECE)).rounded_full().bg(Theme::of(cx).accent)
    }
}

/// Everything that goes on, kept up to date while the pointer rests on the bar.
struct Doing(WeakEntity<Workspace>);

impl Render for Doing {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let work = self.0.upgrade().map(|w| w.read(cx).work(cx)).unwrap_or_default();
        let hint = match &work[..] {
            [one] => one.act.as_ref().map(|a| a.0),
            _ => None,
        };
        div().pt(px(6.)).pl(px(4.)).when(!work.is_empty(), |d| {
            d.child(
                popup(cx)
                    .px(px(10.))
                    .py(px(7.))
                    .max_w(px(420.))
                    .rounded(px(6.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .text_size(px(12.))
                    .children(work.iter().map(|w| div().child(w.line())))
                    .children(hint.map(|h| div().text_color(theme.muted).child(h))),
            )
        })
    }
}

impl Workspace {
    /// What was asked for comes first, then what Phoenix does on its own.
    fn work(&self, cx: &App) -> Vec<Work> {
        let project = self.project.read(cx);
        let mut all: Vec<Work> = project.jobs().into_iter().map(|told| Work { told, paused: false, act: None }).collect();
        if let Some(text) = &self.assisting {
            all.push(Work { act: Some(("Click to stop", Rc::new(|w: &mut Self, _: &mut Window, cx: &mut Context<Self>| w.stop_assisting(cx)))), ..Work::new(text.trim_end_matches('…').into()) });
        }
        if let Updates::Installing(release, progress) = Updates::of(cx) {
            let told = Told { title: format!("Downloading Phoenix {}", release.version), ..progress.told() };
            all.push(Work { told, paused: false, act: None });
        }
        if project.checking {
            all.push(Work::new("Checking the syntax of every file".into()));
        }
        if let Some(a) = &project.indexing {
            let count = if a.total == 0 { a.why.clone() } else { format!("{} of {} files. {}", usage::thousands(a.done), usage::thousands(a.total), a.why) };
            let share = (a.total > 0).then(|| a.done as f32 / a.total as f32);
            let told = Told { title: if a.paused { "Indexing is paused" } else { "Indexing" }.into(), detail: count, share };
            all.push(Work { told, paused: a.paused, act: Some(("Click to pause it", Rc::new(|w: &mut Self, window: &mut Window, cx: &mut Context<Self>| w.index_menu(window.mouse_position(), window, cx)))) });
        }
        all.extend(project.engines.iter().filter_map(|(name, status, _)| match status {
            Status::Working(what) => Some(Work::new(format!("{name}: {what}"))),
            Status::Starting => Some(Work::new(format!("Starting {name}"))),
            _ => None,
        }));
        all
    }

    /// The first of them by name with a bar, and how many more there are. Nothing while nothing goes on.
    pub(super) fn activity(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let theme = Theme::of(cx).clone();
        let work = self.work(cx);
        let first = work.first()?;
        let (title, more, paused) = (first.told.title.clone(), work.len() - 1, first.paused);
        let bar = div().relative().flex_none().w(px(WIDTH)).h(px(4.)).rounded_full().overflow_hidden().bg(theme.faint.opacity(0.35));
        let bar = match first.told.share {
            Some(share) => bar.child(div().h_full().w(relative(share.clamp(0.03, 1.))).rounded_full().bg(if paused { theme.faint } else { theme.accent })),
            None if paused => bar,
            None => bar.child(self.slide.clone()),
        };
        let own = cx.entity().downgrade();
        let clickable = work.iter().any(|w| w.act.is_some());
        Some(
            div()
                .id("activity")
                .h_full()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .when(clickable, |d| d.cursor_pointer())
                .child(div().max_w(px(260.)).truncate().child(title))
                .when(more > 0, |d| d.child(div().text_color(theme.faint).child(format!("+{more}"))))
                .child(bar)
                .tooltip(move |_, cx| {
                    let own = own.clone();
                    cx.new(|_| Doing(own)).into()
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    let mut work = this.work(cx);
                    if work.len() == 1 {
                        if let Some((_, act)) = work.remove(0).act {
                            act(this, window, cx);
                        }
                        return;
                    }
                    if work.iter().all(|w| w.act.is_none()) {
                        return;
                    }
                    let items = work.into_iter().map(|w| {
                        let line = w.act.as_ref().map_or(w.line(), |(hint, _)| format!("{}  ·  {}", w.line(), hint.trim_start_matches("Click to ")));
                        MenuItem::new(line, move |this, window, cx| if let Some((_, act)) = &w.act { act(this, window, cx) })
                    });
                    let items = items.collect();
                    this.show_menu(window.mouse_position(), items, window, cx);
                })),
        )
    }
}
