//! The latest commits as a list that can be changed: other words, another order, some joined, some gone. Nothing
//! happens until it is applied, and Undo takes it back afterwards.
use crate::editor::{Editor, EditorEvent, Mode};
use crate::panels::list_row;
use crate::theme::Theme;
use crate::ui::*;
use crate::workspace::Workspace;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use phoenix_core::git::Commit;
use phoenix_core::rewrite::{Act, Line};

actions!(history, [Apply]);

struct Row {
    commit: Commit,
    /// The whole message, as it is now.
    original: String,
    act: Act,
    /// Only once the user wrote one.
    message: Option<String>,
}

#[derive(Clone, Copy)]
struct Moving(usize);

struct Ghost(SharedString);
impl Render for Ghost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        div().max_w(px(360.)).truncate().px(px(9.)).py(px(4.)).rounded(px(7.)).bg(theme.popup).border_1().border_color(theme.accent).text_size(px(12.5)).text_color(theme.text).child(self.0.clone())
    }
}

pub struct HistoryView {
    branch: String,
    /// The order git has, to see whether anything is different.
    before: Vec<String>,
    /// Oldest first, as they will be made. Shown the other way round, like the log.
    rows: Vec<Row>,
    /// Branches of the server that have these commits already.
    published: Vec<String>,
    selected: usize,
    message: Entity<Editor>,
    workspace: WeakEntity<Workspace>,
    pub focus: FocusHandle,
    _subscription: Subscription,
}

impl HistoryView {
    pub fn new(branch: String, commits: Vec<Commit>, messages: Vec<String>, published: Vec<String>, at: usize, workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let message = Editor::simple(Mode::Text, "Message", window, cx);
        let subscription = cx.subscribe(&message, |this: &mut Self, field, event, cx| {
            if matches!(event, EditorEvent::Changed) {
                let text = field.read(cx).text(cx).trim_end().to_string();
                let at = this.head_of(this.selected);
                this.rows[at].message = (text != this.joined(at)).then_some(text);
                cx.notify();
            }
        });
        let before = commits.iter().map(|c| c.hash.clone()).collect();
        let rows = commits.into_iter().zip(messages).map(|(commit, original)| Row { commit, original, act: Act::Keep, message: None }).collect();
        let mut view = Self { branch, before, rows, published, selected: 0, message, workspace, focus: cx.focus_handle(), _subscription: subscription };
        view.select(at, cx);
        view
    }

    /// The commit a row ends up in: itself, or the one it joins.
    fn head_of(&self, at: usize) -> usize {
        if self.rows[at].act != Act::Join {
            return at;
        }
        (0..at).rev().find(|i| self.rows[*i].act == Act::Keep).unwrap_or(at)
    }

    /// The messages of a commit and of all that join it.
    fn joined(&self, at: usize) -> String {
        let mut text = vec![self.rows[at].original.clone()];
        for row in &self.rows[at + 1..] {
            match row.act {
                Act::Join => text.push(row.original.clone()),
                Act::Drop => {}
                Act::Keep => break,
            }
        }
        text.join("\n\n")
    }

    fn select(&mut self, at: usize, cx: &mut Context<Self>) {
        self.selected = at.min(self.rows.len() - 1);
        let head = self.head_of(self.selected);
        let text = self.rows[head].message.clone().unwrap_or_else(|| self.joined(head));
        self.message.update(cx, |m, cx| if m.text(cx) != text { m.set_value(&text, cx) });
        cx.notify();
    }

    fn act(&mut self, at: usize, act: Act, cx: &mut Context<Self>) {
        self.rows[at].act = act;
        self.settle();
        self.select(at, cx);
    }

    /// The oldest commit that stays has nothing before it to join.
    fn settle(&mut self) {
        if let Some(first) = self.rows.iter_mut().find(|r| r.act != Act::Drop) {
            first.act = Act::Keep;
        }
    }

    fn move_to(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from != to && from < self.rows.len() && to < self.rows.len() {
            let row = self.rows.remove(from);
            self.rows.insert(to, row);
            self.settle();
            self.select(to, cx);
        }
    }

    fn changed(&self) -> bool {
        self.rows.iter().any(|r| r.act != Act::Keep || r.message.is_some()) || self.rows.iter().map(|r| &r.commit.hash).ne(self.before.iter())
    }

    fn lines(&self) -> Vec<Line> {
        self.rows
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let joins = r.act == Act::Keep && self.joined(i) != r.original;
                let message = r.message.clone().or_else(|| joins.then(|| self.joined(i))).filter(|_| r.act == Act::Keep);
                Line { hash: r.commit.hash.clone(), act: r.act, message }
            })
            .collect()
    }

    fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (from, lines) = (self.before[0].clone(), self.lines());
        if !self.changed() {
            return;
        }
        if lines.iter().all(|l| l.act == Act::Drop) || lines.iter().any(|l| l.message.as_ref().is_some_and(|m| m.trim().is_empty())) {
            let text = if lines.iter().all(|l| l.act == Act::Drop) { "At least one commit has to stay" } else { "A commit needs a message" };
            let _ = self.workspace.update(cx, |w, cx| w.show_toast(text.into(), true, cx));
            return;
        }
        let workspace = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            let _ = workspace.update(cx, |w, cx| w.apply_history(from, lines, window, cx));
        });
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) {
            return;
        }
        let (at, last, m) = (self.selected, self.rows.len() - 1, event.keystroke.modifiers);
        // Up on the screen is later in time.
        match event.keystroke.key.as_str() {
            "up" if m.alt => self.move_to(at, (at + 1).min(last), cx),
            "down" if m.alt => self.move_to(at, at.saturating_sub(1), cx),
            "up" => self.select((at + 1).min(last), cx),
            "down" => self.select(at.saturating_sub(1), cx),
            "k" if !m.modified() => self.act(at, Act::Keep, cx),
            "j" if !m.modified() => self.act(at, Act::Join, cx),
            "d" | "backspace" if !m.modified() => self.act(at, Act::Drop, cx),
            "enter" if !m.modified() => {
                let focus = self.message.read(cx).focus.clone();
                window.focus(&focus, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn render_row(&self, at: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::of(cx).clone();
        let row = &self.rows[at];
        let (gone, joins) = (row.act == Act::Drop, row.act == Act::Join);
        let subject = row.message.as_ref().and_then(|m| m.lines().next()).map(str::to_string).unwrap_or_else(|| row.commit.subject.clone());
        let label = SharedString::from(subject.clone());
        let accent = theme.accent;
        // What cannot be chosen is not offered: the oldest that stays has nothing to join.
        let first = self.rows.iter().position(|r| r.act != Act::Drop) == Some(at);
        let choices = [(Act::Keep, "Keep"), (Act::Join, "Join"), (Act::Drop, "Drop")].into_iter().map(|(act, name)| {
            let on = row.act == act;
            let never = first && act == Act::Join;
            div()
                .id((name, at))
                .h(px(20.))
                .px(px(8.))
                .flex()
                .items_center()
                .rounded(px(5.))
                .text_size(px(11.5))
                .when(on, |d| d.bg(theme.selected).text_color(if act == Act::Drop { theme.error } else { theme.text }))
                .when(!on, |d| d.text_color(theme.faint).hover(|s| s.bg(theme.hover)))
                .child(name)
                .when(never, |d| d.invisible())
                .when(!never, |d| d.on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.focus.clone(), cx);
                    this.act(at, act, cx)
                })))
        });
        let choices: Vec<_> = choices.collect();
        list_row(("commit", at), self.selected == at, cx)
            .h(px(34.))
            .child(div().w(px(16.)).flex_none().flex().justify_center().child(if joins { small_icon("down", theme.accent).size(px(12.)).into_any_element() } else { div().size(px(8.)).rounded_full().bg(if gone { theme.faint } else { theme.accent }).into_any_element() }))
            .child(div().flex_1().min_w(px(0.)).truncate().when(joins, |d| d.pl(px(14.)).text_color(theme.muted)).when(gone, |d| d.line_through().text_color(theme.faint)).child(subject))
            .when(row.message.is_some(), |d| d.child(div().flex_none().text_size(px(11.)).text_color(theme.accent).child("new message")))
            .child(div().w(px(110.)).flex_none().truncate().text_size(px(12.)).text_color(theme.muted).child(row.commit.author.clone()))
            .child(div().w(px(62.)).flex_none().font_family(crate::assets::CODE_FONT).text_size(px(11.5)).text_color(theme.faint).child(row.commit.hash[..7].to_string()))
            .child(div().flex_none().flex().gap(px(1.)).children(choices))
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.focus.clone(), cx);
                this.select(at, cx)
            }))
            .on_drag(Moving(at), move |_, _, _, cx| {
                let label = label.clone();
                cx.new(|_| Ghost(label))
            })
            .drag_over::<Moving>(move |s, _, _, _| s.bg(accent.opacity(0.18)))
            .on_drop(cx.listener(move |this, from: &Moving, _, cx| this.move_to(from.0, at, cx)))
            .into_any_element()
    }
}

impl Render for HistoryView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let count = self.rows.len();
        let stay = self.rows.iter().filter(|r| r.act == Act::Keep).count();
        let changed = self.changed();
        let title = match (changed, stay == count) {
            (true, false) => format!("{count} commits on {} become {stay}", self.branch),
            _ => format!("{count} commit{} on {}", if count == 1 { "" } else { "s" }, self.branch),
        };
        let warning = (!self.published.is_empty()).then(|| {
            div().flex_none().px(px(16.)).py(px(8.)).border_b_1().border_color(theme.border).bg(theme.warning.opacity(0.1)).text_size(px(12.5)).line_height(px(18.)).child(format!(
                "{} has these commits already. After changing them you have to replace them there too, and anyone who has them gets into trouble.",
                self.published.join(", ")
            ))
        });
        let bar = div()
            .h(px(44.))
            .flex_none()
            .pl(px(16.))
            .pr(px(10.))
            .flex()
            .items_center()
            .gap(px(8.))
            .border_b_1()
            .border_color(theme.border)
            .child(div().flex_1().min_w(px(0.)).truncate().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(button("apply", "Apply", true, cx).when(!changed, |d| d.opacity(0.5)).on_click(cx.listener(|this, _, window, cx| this.apply(window, cx))));
        let rows: Vec<AnyElement> = (0..count).rev().map(|i| self.render_row(i, cx)).collect();
        let joins = self.rows[self.selected].act == Act::Join;
        let note = if joins { "It joins the commit below, which then has this message" } else { "Message" };
        let hint = "Up and Down choose, with Alt they move the commit. K keeps, J joins it with the one below, D drops, Enter goes to the message.";
        div()
            .size_full()
            .track_focus(&self.focus)
            .key_context("History")
            .on_action(cx.listener(|this, _: &Apply, window, cx| this.apply(window, cx)))
            .on_key_down(cx.listener(Self::key))
            .flex()
            .flex_col()
            .text_size(px(13.))
            .child(bar)
            .children(warning)
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(div().id("history-rows").flex_1().min_h(px(0.)).p(px(8.)).overflow_y_scroll().children(rows))
                            .child(div().flex_none().px(px(16.)).py(px(9.)).text_size(px(12.)).line_height(px(17.)).text_color(theme.muted).child(hint)),
                    )
                    .child(
                        div()
                            .w(relative(0.36))
                            .min_w(px(240.))
                            .flex_none()
                            .h_full()
                            .p(px(14.))
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .border_l_1()
                            .border_color(theme.border)
                            .child(div().flex_none().text_size(px(12.)).text_color(theme.muted).child(note))
                            .child(div().id("history-message").flex_1().min_h(px(0.)).p(px(9.)).rounded(px(8.)).border_1().border_color(theme.border).child(self.message.clone())),
                    ),
            )
    }
}
