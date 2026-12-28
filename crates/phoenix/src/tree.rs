//! The Project tool window: folders read as they are opened, coloured by git state.
use crate::project::{Project, ProjectEvent};
use crate::theme::Theme;
use crate::ui::*;
use crate::workspace::{MenuItem, Workspace};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

struct Row {
    path: PathBuf,
    name: String,
    depth: usize,
    dir: bool,
    ignored: bool,
}

pub struct Tree {
    project: Entity<Project>,
    workspace: WeakEntity<Workspace>,
    open: HashSet<PathBuf>,
    rows: Vec<Row>,
    colors: HashMap<PathBuf, phoenix_core::git::ChangeKind>,
    pub selected: Option<PathBuf>,
    list: UniformListScrollHandle,
    pub focus: FocusHandle,
}

impl Focusable for Tree {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Tree {
    pub fn new(project: Entity<Project>, workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&project, |this, _, event, cx| match event {
            ProjectEvent::Files => this.rebuild(cx),
            ProjectEvent::Git => this.recolor(cx),
            _ => {}
        })
        .detach();
        let open = project.read(cx).root.iter().cloned().collect();
        let mut tree =
            Self { project, workspace, open, rows: Vec::new(), colors: HashMap::new(), selected: None, list: UniformListScrollHandle::new(), focus: cx.focus_handle() };
        tree.rebuild(cx);
        tree
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.rows.clear();
        let Some(root) = self.project.read(cx).root.clone() else { return };
        let project = self.project.read(cx);
        fn visit(dir: &Path, depth: usize, dim: bool, open: &HashSet<PathBuf>, project: &Project, rows: &mut Vec<Row>) {
            let mut entries: Vec<(bool, String, PathBuf)> = std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| (e.path().is_dir(), e.file_name().to_string_lossy().to_string(), e.path()))
                .filter(|(_, name, _)| name != ".git" && name != ".DS_Store")
                .collect();
            entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase())));
            for (is_dir, name, path) in entries {
                let ignored = dim || project.is_ignored(&path, is_dir);
                let expand = is_dir && open.contains(&path);
                rows.push(Row { path: path.clone(), name, depth, dir: is_dir, ignored });
                if expand {
                    visit(&path, depth + 1, ignored, open, project, rows);
                }
            }
        }
        let name = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        self.rows.push(Row { path: root.clone(), name, depth: 0, dir: true, ignored: false });
        if self.open.contains(&root) {
            visit(&root, 1, false, &self.open, project, &mut self.rows);
        }
        self.recolor(cx);
    }

    fn recolor(&mut self, cx: &mut Context<Self>) {
        self.colors.clear();
        let project = self.project.read(cx);
        if let Some(repo) = &project.repo {
            for change in &project.git.changes {
                let path = repo.root.join(&change.path);
                for folder in path.ancestors().skip(1).take_while(|p| p.starts_with(&repo.root)) {
                    self.colors.entry(folder.to_path_buf()).or_insert(phoenix_core::git::ChangeKind::Modified);
                }
                self.colors.insert(path, change.kind);
            }
        }
        cx.notify();
    }

    /// Opens folders down to a file and selects it.
    pub fn reveal(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(root) = self.project.read(cx).root.clone() else { return };
        if !path.starts_with(&root) {
            return;
        }
        self.open.extend(path.ancestors().skip(1).take_while(|p| p.starts_with(&root)).map(Path::to_path_buf));
        self.selected = Some(path.to_path_buf());
        self.rebuild(cx);
        if let Some(at) = self.rows.iter().position(|r| r.path == path) {
            self.list.scroll_to_item(at, ScrollStrategy::Center);
        }
    }

    fn click(&mut self, index: usize, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index) else { return };
        let (path, dir) = (row.path.clone(), row.dir);
        self.selected = Some(path.clone());
        window.focus(&self.focus, cx);
        if dir {
            if !self.open.remove(&path) {
                self.open.insert(path);
            }
            self.rebuild(cx);
        } else {
            let keep = event.click_count() > 1;
            let _ = self.workspace.update(cx, |w, cx| w.open_path(&path, None, !keep, window, cx));
        }
        cx.notify();
    }

    fn step(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.selected.as_ref().and_then(|s| self.rows.iter().position(|r| r.path == *s)).unwrap_or(0);
        let next = (at as isize + delta).clamp(0, self.rows.len() as isize - 1) as usize;
        let Some(row) = self.rows.get(next) else { return };
        self.selected = Some(row.path.clone());
        self.list.scroll_to_item(next, ScrollStrategy::Nearest);
        // Walking the tree previews files, so reading around costs one key.
        if !row.dir {
            let path = row.path.clone();
            let _ = self.workspace.update(cx, |w, cx| w.preview_path(&path, window, cx));
        }
        cx.notify();
    }

    fn expand(&mut self, open: bool, cx: &mut Context<Self>) {
        let Some(path) = self.selected.clone() else { return };
        if open && path.is_dir() {
            self.open.insert(path);
        } else if !open && !self.open.remove(&path) {
            self.selected = path.parent().map(Path::to_path_buf);
        }
        self.rebuild(cx);
    }

    fn menu(&mut self, index: usize, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index) else { return };
        let (path, is_root) = (row.path.clone(), row.depth == 0);
        self.selected = Some(path.clone());
        let folder = if row.dir { path.clone() } else { path.parent().unwrap_or(&path).to_path_buf() };
        let relative = self.project.read(cx).relative(&path);
        let mut items = vec![
            MenuItem::new("New File…", {
                let folder = folder.clone();
                move |w, window, cx| w.create_path(folder.clone(), false, window, cx)
            }),
            MenuItem::new("New Folder…", {
                let folder = folder.clone();
                move |w, window, cx| w.create_path(folder.clone(), true, window, cx)
            }),
            MenuItem::separator(),
            MenuItem::new("Find in Folder…", {
                let mask = if is_root { String::new() } else { format!("{}/**", self.project.read(cx).relative(&folder)) };
                move |w, window, cx| w.find_in_files(Some(mask.clone()), window, cx)
            }),
            MenuItem::new("Open in Terminal", {
                let folder = folder.clone();
                move |w, window, cx| w.new_terminal(Some(folder.clone()), window, cx)
            }),
            MenuItem::new(if cfg!(target_os = "macos") { "Reveal in Finder" } else { "Show in File Manager" }, {
                let path = path.clone();
                move |_, _, cx| cx.reveal_path(&path)
            }),
            MenuItem::new("Copy Path", {
                let path = path.clone();
                move |_, _, cx| cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(path.to_string_lossy().to_string()))
            }),
            MenuItem::new("Copy Relative Path", move |_, _, cx| {
                cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(relative.clone()))
            }),
        ];
        if !is_root {
            let target = path.clone();
            items.push(MenuItem::separator());
            items.push(MenuItem::new("Rename…", move |w, window, cx| w.rename_path(target.clone(), window, cx)));
            items.push(MenuItem::new("Move to Trash", move |w, window, cx| w.trash_path(path.clone(), window, cx)));
        }
        let _ = self.workspace.update(cx, |w, cx| w.show_menu(position, items, window, cx));
    }
}

impl Render for Tree {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::editor::{Down, Left, Newline, Right, Up};
        let header = panel_header("Project", cx)
            .child(icon_button("locate", "locate", "Select the open file", cx).on_click(cx.listener(|this, _, _, cx| {
                let path = this.workspace.upgrade().and_then(|w| w.read(cx).active_path(cx));
                if let Some(path) = path {
                    this.reveal(&path, cx);
                }
            })))
            .child(icon_button("collapse", "collapse", "Collapse all", cx).on_click(cx.listener(|this, _, _, cx| {
                this.open = this.project.read(cx).root.iter().cloned().collect();
                this.rebuild(cx);
            })));
        let list = uniform_list(
            "tree",
            self.rows.len(),
            cx.processor(|this, range: Range<usize>, window, cx| {
                let theme = Theme::of(cx).clone();
                let focused = this.focus.is_focused(window);
                range
                    .map(|i| {
                        let row = &this.rows[i];
                        let on = this.selected.as_ref() == Some(&row.path);
                        let color = if row.ignored { theme.faint } else { this.colors.get(&row.path).filter(|_| !row.dir).map_or(theme.text, |k| theme.change(*k)) };
                        let arrow = if row.dir {
                            small_icon(if this.open.contains(&row.path) { "down" } else { "right" }, theme.muted).size(px(12.)).into_any_element()
                        } else {
                            div().size(px(12.)).flex_none().into_any_element()
                        };
                        let glyph = if row.dir {
                            icon("folder", if row.ignored { theme.faint } else { theme.muted }).into_any_element()
                        } else {
                            file_badge(this.project.read(cx).packs.for_path(&row.path).as_deref(), cx)
                        };
                        div()
                            .id(i)
                            .h(px(25.))
                            .w_full()
                            .pl(px(4. + row.depth as f32 * 15.))
                            .pr(px(6.))
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_size(px(13.))
                            .text_color(color)
                            .when(on, |d| d.bg(if focused { theme.selected } else { theme.hover }))
                            .when(!on, |d| d.hover(|s| s.bg(theme.hover)))
                            .child(arrow)
                            .child(glyph)
                            .child(div().flex_1().min_w(px(0.)).truncate().when(row.depth == 0, |d| d.font_weight(FontWeight::SEMIBOLD)).child(row.name.clone()))
                            .on_click(cx.listener(move |this, event, window, cx| this.click(i, event, window, cx)))
                            .on_mouse_down(MouseButton::Right, cx.listener(move |this, event: &MouseDownEvent, window, cx| this.menu(i, event.position, window, cx)))
                            .into_any_element()
                    })
                    .collect()
            }),
        ).px(px(6.))
        .track_scroll(&self.list)
        .flex_1();
        div()
            .size_full()
            .flex()
            .flex_col()
            .key_context("Tree")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Up, window, cx| this.step(-1, window, cx)))
            .on_action(cx.listener(|this, _: &Down, window, cx| this.step(1, window, cx)))
            .on_action(cx.listener(|this, _: &Right, _, cx| this.expand(true, cx)))
            .on_action(cx.listener(|this, _: &Left, _, cx| this.expand(false, cx)))
            .on_action(cx.listener(|this, _: &Newline, window, cx| {
                if let Some(path) = this.selected.clone().filter(|p| p.is_file()) {
                    let _ = this.workspace.update(cx, |w, cx| w.open_path(&path, None, false, window, cx));
                }
            }))
            .child(header)
            .child(list)
            .child(div().h(px(6.)))
    }
}
