//! Minimizing and closing, the same for every window: tool windows and popups. Minimizing puts a window away as it is;
//! closing also ends what is inside.
use super::*;
use crate::theme::Theme;
use crate::ui::*;

/// A popup that was put away, with all it needs to come back as it was.
pub struct Parked {
    overlay: Overlay,
    subscriptions: Vec<Subscription>,
    focus: FocusHandle,
    closed: Option<Rc<dyn Fn(&mut App)>>,
}

impl Overlay {
    /// What it is called when it is put away. Menus have no name and cannot be.
    fn name(&self, cx: &App) -> Option<(&'static str, SharedString)> {
        Some(match self {
            Overlay::Picker(p) if p.read(cx).title.is_empty() => ("search", "Find Anything".into()),
            Overlay::Picker(p) => ("search", p.read(cx).title.clone()),
            Overlay::Find(_) => ("find", "Find in Files".into()),
            Overlay::Settings(_) => ("settings", "Settings".into()),
            Overlay::Projects(_) => ("folder", "Projects".into()),
            Overlay::Breakpoint(_) => ("bug", "Breakpoint".into()),
            Overlay::Connect(_) => ("database", "Connection".into()),
            Overlay::Prompt(p) => ("info", p.title.clone().into()),
            Overlay::Menu(..) | Overlay::Memory => return None,
        })
    }
}

/// The two buttons. The caller says where they are.
fn buttons(id: &str, close: String, cx: &mut Context<Workspace>, minimize: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static, end: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static) -> Div {
    let keys = crate::dialogs::shortcut(&crate::keymap::MinimizeWindow, cx).unwrap_or_default();
    div()
        .absolute()
        .flex()
        .items_center()
        .gap(px(1.))
        .child(icon_button(SharedString::from(format!("minimize-{id}")), "minus", format!("Minimize  {keys}"), cx).on_click(cx.listener(move |this, _, window, cx| minimize(this, window, cx))))
        .child(icon_button(SharedString::from(format!("close-{id}")), "close", close, cx).on_click(cx.listener(move |this, _, window, cx| end(this, window, cx))))
}

impl Workspace {
    // ---------------------------------------------------------------- tool windows

    /// Whether something in a tool goes on, or would be lost by closing it.
    pub(super) fn keeps(&self, tool: Tool, cx: &App) -> bool {
        match tool {
            Tool::Terminal => !self.terminals.is_empty(),
            Tool::Run => !self.runs.is_empty(),
            Tool::Debug => self.project.read(cx).debug.is_some(),
            Tool::Agent => self.agent.read(cx).has_conversation(),
            Tool::Find => !self.find.read(cx).title.is_empty(),
            _ => false,
        }
    }

    pub(super) fn tool_buttons(&self, tool: Tool, cx: &mut Context<Self>) -> Div {
        let close = match tool {
            Tool::Terminal => "Close and end the terminals",
            Tool::Run => "Close and stop what runs",
            Tool::Debug if self.keeps(tool, cx) => "Close and stop debugging",
            Tool::Agent if self.keeps(tool, cx) => "Close and end the conversation",
            Tool::Find if self.keeps(tool, cx) => "Close and clear the results",
            _ => "Close",
        };
        buttons(&format!("{tool:?}"), close.into(), cx, move |w, window, cx| w.put_away(tool, window, cx), move |w, window, cx| w.close_tool(tool, window, cx)).top(px(5.)).right(px(6.))
    }

    /// Hides a tool window. Everything in it goes on, and its button brings it back.
    pub fn put_away(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        self.tools.hide(tool);
        self.save_session(cx);
        self.focus_code_again(window, cx);
        cx.notify();
    }

    fn focus_code_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.active_tab().map(|t| t.focus(cx)).unwrap_or(self.focus.clone());
        window.focus(&focus, cx);
    }

    /// Hides a tool window and ends what is in it. Asks first when that would stop or lose something.
    pub fn close_tool(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        let count = |n: usize, one: &str, many: &str| if n == 1 { one.to_string() } else { many.replace('#', &n.to_string()) };
        let asks = match tool {
            Tool::Terminal => match self.terminals.iter().filter(|t| t.read(cx).is_busy()).count() {
                0 => None,
                n => Some(("Close the terminals?", count(n, "A program is still running in one of them and would stop.", "Programs are still running in # of them and would stop."))),
            },
            Tool::Run => match self.runs.iter().filter(|r| r.read(cx).is_running()).map(|r| r.read(cx).title.clone()).collect::<Vec<_>>() {
                names if names.is_empty() => None,
                names => Some(("Stop and close?", count(names.len(), &format!("{} is still running.", names[0]), "# programs are still running."))),
            },
            Tool::Debug if self.keeps(tool, cx) => Some(("Stop debugging?", "The program that is being debugged would stop.".to_string())),
            Tool::Agent if self.keeps(tool, cx) => Some(("End this conversation?", "The agent stops and what was said here goes. Changes it made to files stay.".to_string())),
            _ => None,
        };
        match asks {
            Some((title, text)) => self.confirm(title, &format!("{text} To keep it, minimize the window instead."), "Close", window, cx, move |w, window, cx| w.end_tool(tool, window, cx)),
            None => self.end_tool(tool, window, cx),
        }
    }

    fn end_tool(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        match tool {
            Tool::Terminal => (self.terminals, self.terminal) = (Vec::new(), 0),
            Tool::Run => (self.runs, self.run) = (Vec::new(), 0),
            Tool::Debug if self.keeps(tool, cx) => self.project.update(cx, |p, cx| p.stop_debugging(cx)),
            Tool::Agent => {
                self.agent_waiting = false;
                self.agent.update(cx, |a, cx| a.reset(cx));
            }
            Tool::Find => self.find.update(cx, |f, cx| f.show(String::new(), Vec::new(), cx)),
            Tool::Plugin(id) => {
                self.plugin_panels.remove(&id);
            }
            _ => {}
        }
        self.put_away(tool, window, cx);
    }

    /// The tool window that a shortcut means: the one last used, or any that is open.
    fn front_tool(&self) -> Option<Tool> {
        self.last_tool.filter(|t| self.tools.is_open(*t)).or_else(|| Place::ALL.iter().rev().find_map(|p| self.tools.at(*p)))
    }

    pub(super) fn minimize_front(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() {
            self.park(window, cx)
        } else if let Some(tool) = self.front_tool() {
            self.put_away(tool, window, cx)
        }
    }

    pub(super) fn close_front(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() {
            self.dismiss(window, cx)
        } else if let Some(tool) = self.front_tool() {
            self.close_tool(tool, window, cx)
        }
    }

    // ---------------------------------------------------------------- popups

    pub(super) fn popup_buttons(&self, top: f32, cx: &mut Context<Self>) -> Div {
        buttons("popup", "Close  Esc".into(), cx, |w, window, cx| w.park(window, cx), |w, window, cx| w.dismiss(window, cx)).top(px(top)).right(px(8.))
    }

    /// Puts the popup on screen away into the status bar, with what was typed and found in it.
    pub fn park(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.as_ref().is_none_or(|o| o.0.name(cx).is_none()) {
            // The memory window has its button in the status bar anyway.
            return self.dismiss(window, cx);
        }
        let (Some((overlay, subscriptions)), Some(focus)) = (self.overlay.take(), self.overlay_focus.take()) else { return };
        // One of each name is enough: this one takes the place of the last.
        let same = self.parked.iter().position(|p| p.overlay.name(cx).map(|n| n.1) == overlay.name(cx).map(|n| n.1));
        if let Some(at) = same {
            self.drop_parked(at, cx);
        }
        self.parked.push(Parked { overlay, subscriptions, focus, closed: self.on_dismiss.take() });
        self.give_back_keyboard(window, cx);
    }

    pub fn unpark(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        if at >= self.parked.len() {
            return;
        }
        self.dismiss(window, cx);
        let parked = self.parked.remove(at);
        self.set_overlay(parked.overlay, parked.focus, parked.subscriptions, window, cx);
        self.on_dismiss = parked.closed;
    }

    /// Brings back the popup of this name when it was put away.
    pub fn unpark_named(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let at = self.parked.iter().position(|p| p.overlay.name(cx).is_some_and(|n| n.1 == name));
        at.map(|at| self.unpark(at, window, cx)).is_some()
    }

    fn drop_parked(&mut self, at: usize, cx: &mut Context<Self>) {
        if let Some(closed) = self.parked.remove(at).closed {
            cx.defer(move |cx| closed(cx));
        }
        cx.notify();
    }

    /// The popups that were put away, in the status bar.
    pub(super) fn parked_chips(&self, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        let theme = Theme::of(cx).clone();
        let names: Vec<_> = self.parked.iter().filter_map(|p| p.overlay.name(cx)).collect();
        names
            .into_iter()
            .enumerate()
            .map(|(i, (glyph, name))| {
                let tip = SharedString::from(format!("Bring back {name}"));
                div()
                    .id(("parked", i))
                    .h(px(21.))
                    .pl(px(7.))
                    .pr(px(3.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(5.))
                    .rounded(px(6.))
                    .bg(theme.hover)
                    .text_color(theme.text)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.selected))
                    .tooltip(move |_, cx| tooltip(tip.clone(), cx))
                    .child(small_icon(glyph, theme.muted).size(px(12.)))
                    .child(div().max_w(px(150.)).truncate().child(name))
                    .child(div().id(("parked-close", i)).size(px(15.)).flex().items_center().justify_center().rounded(px(4.)).hover(|s| s.bg(theme.border)).child(small_icon("close", theme.muted).size(px(10.))).on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.drop_parked(i, cx);
                    })))
                    .on_click(cx.listener(move |this, _, window, cx| this.unpark(i, window, cx)))
            })
            .collect()
    }
}
