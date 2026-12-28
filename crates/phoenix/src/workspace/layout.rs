//! Where things are: tool windows in six places, editors in a grid of splits, and the session file that
//! brings both back.
use super::Tool;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dock {
    Left,
    Right,
    Bottom,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize)]
pub enum Place {
    LeftTop,
    LeftBottom,
    RightTop,
    RightBottom,
    BottomLeft,
    BottomRight,
}

impl Place {
    pub const ALL: [Place; 6] = [Place::LeftTop, Place::LeftBottom, Place::RightTop, Place::RightBottom, Place::BottomLeft, Place::BottomRight];

    pub fn name(self) -> &'static str {
        match self {
            Place::LeftTop => "Left, top",
            Place::LeftBottom => "Left, bottom",
            Place::RightTop => "Right, top",
            Place::RightBottom => "Right, bottom",
            Place::BottomLeft => "Bottom, left",
            Place::BottomRight => "Bottom, right",
        }
    }
    pub fn dock(self) -> Dock {
        match self {
            Place::LeftTop | Place::LeftBottom => Dock::Left,
            Place::RightTop | Place::RightBottom => Dock::Right,
            _ => Dock::Bottom,
        }
    }
}

/// The arrangement of tool windows. Saved with the project, and by name as a layout.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tools {
    /// Only tools the user moved.
    moved: BTreeMap<Tool, Place>,
    /// Tools in the order the user gave them. Those not in it follow in their usual order.
    order: Vec<Tool>,
    open: BTreeMap<Place, Tool>,
    pub left: f32,
    pub right: f32,
    pub bottom: f32,
    /// How much of a side its first window takes when it holds two.
    pub share: [f32; 3],
    /// The bottom windows run under the side ones.
    pub wide: bool,
    /// What `hide_all` put away.
    hidden: BTreeMap<Place, Tool>,
}

impl Default for Tools {
    fn default() -> Self {
        Self { moved: BTreeMap::new(), order: Vec::new(), open: BTreeMap::new(), left: 270., right: 380., bottom: 270., share: [0.5; 3], wide: false, hidden: BTreeMap::new() }
    }
}

impl Tools {
    pub fn place(&self, tool: Tool) -> Place {
        self.moved.get(&tool).copied().unwrap_or(tool.home())
    }
    /// Where a tool stands among the others, given its usual position.
    pub fn rank(&self, tool: Tool, usual: usize) -> (usize, usize) {
        (self.order.iter().position(|t| *t == tool).unwrap_or(usize::MAX), usual)
    }
    /// Moves a tool one step in its group. `all` is every tool in its present order.
    pub fn step(&mut self, tool: Tool, up: bool, all: Vec<Tool>) {
        let group: Vec<Tool> = all.iter().copied().filter(|t| self.place(*t) == self.place(tool)).collect();
        let Some(at) = group.iter().position(|t| *t == tool) else { return };
        let other = if up { at.checked_sub(1) } else { Some(at + 1) }.and_then(|i| group.get(i)).copied();
        if let Some(other) = other {
            self.order = all;
            let find = |t: Tool| self.order.iter().position(|o| *o == t).unwrap();
            let (a, b) = (find(tool), find(other));
            self.order.swap(a, b);
        }
    }
    pub fn at(&self, place: Place) -> Option<Tool> {
        self.open.get(&place).copied()
    }
    pub fn is_open(&self, tool: Tool) -> bool {
        self.at(self.place(tool)) == Some(tool)
    }
    pub fn show(&mut self, tool: Tool) {
        self.open.insert(self.place(tool), tool);
    }
    pub fn hide(&mut self, tool: Tool) {
        if self.is_open(tool) {
            self.open.remove(&self.place(tool));
        }
    }
    pub fn move_to(&mut self, tool: Tool, place: Place) {
        let open = self.is_open(tool);
        self.hide(tool);
        if place == tool.home() { self.moved.remove(&tool) } else { self.moved.insert(tool, place) };
        if open {
            self.show(tool);
        }
    }
    /// Leaves only the editors, or brings back what was there.
    pub fn hide_all(&mut self) {
        if self.open.is_empty() {
            self.open = std::mem::take(&mut self.hidden);
        } else {
            self.hidden = std::mem::take(&mut self.open);
        }
    }
    /// Closes windows of plugins that are not in the list any more.
    pub fn close_plugins(&mut self, known: &[u32]) {
        let gone = |t: &Tool| matches!(t, Tool::Plugin(id) if !known.contains(id));
        self.open.retain(|_, t| !gone(t));
        self.hidden.retain(|_, t| !gone(t));
    }
    pub fn on(&self, dock: Dock) -> Vec<Tool> {
        Place::ALL.iter().filter(|p| p.dock() == dock).filter_map(|p| self.at(*p)).collect()
    }
}

/// How editor panes share the middle. Panes are numbers into the workspace's list.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Node {
    Pane(usize),
    /// Side by side, or stacked when `down`. Each part has a weight.
    Split { down: bool, parts: Vec<(f32, Node)> },
}

impl Node {
    pub fn leaves(&self) -> Vec<usize> {
        match self {
            Node::Pane(i) => vec![*i],
            Node::Split { parts, .. } => parts.iter().flat_map(|p| p.1.leaves()).collect(),
        }
    }

    /// Puts `new` beside `pane`.
    pub fn split(&mut self, pane: usize, new: usize, down: bool, before: bool) {
        match self {
            Node::Pane(i) if *i == pane => {
                let mut parts = vec![(1., Node::Pane(pane)), (1., Node::Pane(new))];
                if before {
                    parts.reverse();
                }
                *self = Node::Split { down, parts };
            }
            Node::Pane(_) => {}
            Node::Split { down: d, parts } => {
                // In a split that already runs this way, join it instead of nesting.
                if let Some(at) = parts.iter().position(|p| p.1 == Node::Pane(pane)).filter(|_| *d == down) {
                    let half = parts[at].0 / 2.;
                    parts[at].0 = half;
                    parts.insert(if before { at } else { at + 1 }, (half, Node::Pane(new)));
                } else {
                    parts.iter_mut().for_each(|p| p.1.split(pane, new, down, before));
                }
            }
        }
    }

    /// Drops a pane and renumbers the ones after it.
    pub fn remove(&mut self, pane: usize) {
        fn take(node: &mut Node, pane: usize) {
            match node {
                Node::Pane(i) => *i -= (*i > pane) as usize,
                Node::Split { parts, .. } => {
                    parts.retain(|p| p.1 != Node::Pane(pane));
                    parts.iter_mut().for_each(|p| take(&mut p.1, pane));
                    if parts.len() == 1 {
                        *node = parts.remove(0).1;
                    }
                }
            }
        }
        take(self, pane);
    }

    /// Moves the border after part `at` of the split found by following `path`.
    pub fn resize(&mut self, path: &[usize], at: usize, share: f32) {
        let Node::Split { parts, .. } = self else { return };
        if let Some((first, rest)) = path.split_first() {
            return if let Some(p) = parts.get_mut(*first) { p.1.resize(rest, at, share) };
        }
        let total: f32 = parts.iter().map(|p| p.0).sum();
        let before: f32 = parts[..at].iter().map(|p| p.0).sum();
        if at + 1 < parts.len() {
            let both = parts[at].0 + parts[at + 1].0;
            let least = (total * 0.1).min(both * 0.5);
            let first = (share * total - before).clamp(least, both - least);
            (parts[at].0, parts[at + 1].0) = (first, both - first);
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct SavedTab {
    pub path: PathBuf,
    pub line: u32,
    pub column: u32,
}

#[derive(Serialize, Deserialize)]
pub struct SavedPane {
    pub tabs: Vec<SavedTab>,
    pub active: usize,
}

#[derive(Serialize, Deserialize)]
pub struct Session {
    pub tools: Tools,
    pub grid: Node,
    pub panes: Vec<SavedPane>,
    pub pane: usize,
}

impl Session {
    pub fn load(file: &std::path::Path) -> Option<Self> {
        let session: Self = serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
        let mut leaves = session.grid.leaves();
        leaves.sort_unstable();
        (leaves == (0..session.panes.len()).collect::<Vec<_>>() && session.pane < session.panes.len()).then_some(session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn tools_change_places_only_in_their_group() {
        let mut tools = Tools::default();
        let usual = [Tool::Project, Tool::Commit, Tool::Structure, Tool::Find, Tool::Run];
        let now = |t: &Tools| { let mut all = usual.to_vec(); all.sort_by_key(|x| t.rank(*x, usual.iter().position(|u| u == x).unwrap())); all };
        tools.step(Tool::Run, true, now(&tools));
        assert_eq!(now(&tools), [Tool::Project, Tool::Commit, Tool::Structure, Tool::Run, Tool::Find]);
        tools.step(Tool::Run, true, now(&tools));
        tools.step(Tool::Project, true, now(&tools));
        assert_eq!(now(&tools)[3], Tool::Run, "the first of a group stays first");
        // A tool that is new to a saved order comes last.
        assert!(tools.rank(Tool::Database, 1) > tools.rank(Tool::Find, 9));
    }

    #[core::prelude::v1::test]
    fn panes_split_and_close() {
        let mut grid = Node::Pane(0);
        grid.split(0, 1, false, false);
        grid.split(1, 2, true, false);
        grid.split(0, 3, false, true);
        assert_eq!(grid.leaves(), [3, 0, 1, 2]);
        // Closing any pane keeps the numbers dense and collapses empty splits.
        for gone in 0..4 {
            let mut g = grid.clone();
            g.remove(gone);
            let mut left = g.leaves();
            left.sort_unstable();
            assert_eq!(left, [0, 1, 2], "closing {gone}");
        }
        let mut g = grid.clone();
        g.remove(1);
        g.remove(1);
        g.remove(1);
        assert_eq!(g, Node::Pane(0));
        grid.resize(&[], 0, 0.5);
        let Node::Split { parts, .. } = &grid else { panic!() };
        assert!((parts.iter().map(|p| p.0).sum::<f32>() - 2.).abs() < 0.001 && parts[0].0 > parts[1].0);
    }

    #[core::prelude::v1::test]
    fn tools_move_and_come_back() {
        let mut t = Tools::default();
        t.show(Tool::Project);
        t.show(Tool::Commit);
        assert!(!t.is_open(Tool::Project), "one place shows one tool");
        t.move_to(Tool::Commit, Place::LeftBottom);
        t.show(Tool::Project);
        assert_eq!(t.on(Dock::Left), [Tool::Project, Tool::Commit]);
        t.hide_all();
        assert!(t.on(Dock::Left).is_empty());
        t.hide_all();
        assert_eq!(t.on(Dock::Left).len(), 2);
        let text = serde_json::to_string(&t).unwrap();
        assert_eq!(serde_json::from_str::<Tools>(&text).unwrap(), t);
    }
}
