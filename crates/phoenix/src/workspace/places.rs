//! Finding the way back: bookmarks, recent places, what was copied, earlier versions, scratch files, TODOs.
use super::navigate::{glyph, item};
use super::*;
use crate::editor::Card;
use crate::picker::{Item, fixed};
use crate::ui::file_badge;
use phoenix_core::history;
use phoenix_core::index::TextQuery;

/// What was copied in Phoenix lately, the latest first. It is never written to disk.
#[derive(Default)]
pub struct Clips(pub Vec<String>);
impl Global for Clips {}

impl Clips {
    pub fn add(text: &str, cx: &mut App) {
        if text.trim().is_empty() || text.len() > 1 << 20 {
            return;
        }
        let clips = cx.default_global::<Clips>();
        clips.0.retain(|c| c != text);
        clips.0.insert(0, text.to_string());
        clips.0.truncate(30);
    }
}

pub fn scratch_dir() -> PathBuf {
    phoenix_core::paths::config_dir().join("scratches")
}

fn since(milliseconds: u64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    match now.saturating_sub(milliseconds) / 60_000 {
        0 => "just now".into(),
        1 => "a minute ago".into(),
        m @ 2..=59 => format!("{m} minutes ago"),
        m @ 60..=119 => format!("an hour and {} minutes ago", m - 60),
        m @ 120..=1439 => format!("{} hours ago", m / 60),
        m => phoenix_core::git::ago(milliseconds / 1000).replace("today", &format!("{} hours ago", m / 60)),
    }
}

impl Workspace {
    // ---------------------------------------------------------------- local history

    /// Earlier versions of the open file. The first tab compares, the second brings one back.
    pub fn local_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(editor), Some(path)) = (self.active_editor(), self.active_path(cx)) else { return };
        let Some(root) = self.project.read(cx).root.clone().filter(|r| path.starts_with(r)) else {
            return self.show_toast("Local History follows the files of a project".into(), false, cx);
        };
        let buffer = editor.read(cx).buffer.clone();
        let now = buffer.read(cx).text().to_string();
        let list: Vec<(history::Version, String)> = history::versions(&root, &path).into_iter().filter_map(|v| Some((v.clone(), v.text().ok()?.replace("\r\n", "\n")))).filter(|(_, t)| *t != now).collect();
        if list.is_empty() {
            return self.show_toast("Nothing yet. A version is kept each time this file is saved.".into(), false, cx);
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
        let rows: Vec<_> = list
            .into_iter()
            .map(|(version, text)| {
                let hunks = phoenix_core::git::diff(&text, &now);
                let (add, drop) = hunks.iter().fold((0, 0), |(a, d), h| (a + h.new.len(), d + h.old.len()));
                (since(version.at), version.why.clone(), format!("+{add} −{drop} since"), text)
            })
            .collect();
        let weak = cx.entity().downgrade();
        let rows = Rc::new(rows);
        let title = format!("Local History of {name}");
        let source: crate::picker::Source = Rc::new(move |tab, query, _, _| {
            let query = query.to_lowercase();
            // Also finds a version by something that was in it.
            let hits = rows.iter().filter(|r| query.is_empty() || r.0.contains(&query) || r.1.to_lowercase().contains(&query) || r.3.to_lowercase().contains(&query));
            let items = hits.map(|(when, why, size, text)| {
                let (weak, path, text, buffer, shown) = (weak.clone(), path.clone(), text.clone(), buffer.clone(), format!("{name}, {when}"));
                let act = move |window: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |w, cx| {
                        if tab == 1 {
                            buffer.update(cx, |b, cx| b.set_text(&text, cx));
                            return w.show_toast("Restored. Undo takes it back.".into(), false, cx);
                        }
                        let new = buffer.read(cx).text().to_string();
                        w.show_texts(shown.clone(), path.clone(), text.clone(), new, Some(buffer.clone()), None, window, cx);
                    });
                };
                Item { right: size.clone(), ..item(glyph("history"), when.clone(), why.clone(), act) }
            });
            Task::ready(items.collect())
        });
        self.pick(&title, "Filter by time, reason, or something that was in it", vec!["Compare", "Restore"], 0, "", 600., source, window, cx);
    }

    // ---------------------------------------------------------------- bookmarks

    pub fn toggle_bookmark(&mut self, cx: &mut Context<Self>) {
        let (Some(editor), Some(path)) = (self.active_editor(), self.active_path(cx)) else { return };
        let line = editor.read(cx).position(cx).line;
        self.project.update(cx, |p, cx| p.toggle_bookmark(&path, line, cx));
    }

    pub fn show_bookmarks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let project = self.project.read(cx);
        let mut places = Vec::new();
        for (path, lines) in &project.bookmarks {
            places.extend(lines.iter().map(|line| (path.clone(), Position { line: *line, column: 0 })));
        }
        if places.is_empty() {
            let keys = crate::dialogs::shortcut(&crate::keymap::ToggleBookmark, cx).unwrap_or_default();
            return self.show_toast(format!("No bookmarks yet. {keys} sets one on the line of the caret."), false, cx);
        }
        self.pick_place("Bookmarks", places, window, cx);
    }

    /// Lists lines of code to go to, each with the code itself.
    fn pick_place(&mut self, title: &str, places: Vec<(PathBuf, Position)>, window: &mut Window, cx: &mut Context<Self>) {
        let packs = self.project.read(cx).packs.clone();
        let mut texts: std::collections::HashMap<PathBuf, Vec<String>> = Default::default();
        let items = places.into_iter().filter_map(|(path, at)| {
            let project = self.project.read(cx);
            let lines = texts.entry(path.clone()).or_insert_with(|| {
                let text = project.buffer(&path).map(|b| b.read(cx).text().to_string()).or_else(|| std::fs::read_to_string(&path).ok()).unwrap_or_default();
                text.lines().map(str::to_string).collect()
            });
            // The nearest line that says something, for a caret left on an empty one.
            let text = lines.iter().skip(at.line as usize).find(|l| l.trim().len() > 1)?.trim().chars().take(140).collect::<String>();
            let manifest = packs.for_path(&path);
            let right = format!("{}:{}", project.relative(&path), at.line + 1);
            let base = item(Rc::new(move |cx| file_badge(manifest.as_deref(), cx)), text, "", Self::later(cx, move |w, window, cx| w.open_path(&path, Some(at), false, window, cx)));
            Some(Item { mono: true, right, ..base })
        });
        let items = items.collect();
        self.pick(title, "Filter by code or file", vec![], 0, "", 860., fixed(items), window, cx);
    }

    pub fn recent_locations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.remember(cx);
        let mut seen = std::collections::HashSet::new();
        let here = self.active_path(cx).zip(self.active_editor().map(|e| e.read(cx).position(cx).line));
        let away = |(p, at): &&(PathBuf, Position)| here.as_ref().is_none_or(|(path, line)| path != p || line.abs_diff(at.line) > 3);
        let places: Vec<_> = self.edits.iter().rev().chain(self.history.iter().rev()).filter(away).filter(|(p, at)| seen.insert((p.clone(), at.line / 4))).take(40).cloned().collect();
        if places.is_empty() {
            return self.show_toast("Nowhere else yet".into(), false, cx);
        }
        self.pick_place("Recent Locations", places, window, cx);
    }

    // ---------------------------------------------------------------- copied and scratch text

    pub fn paste_from_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut clips = cx.default_global::<Clips>().0.clone();
        // Something copied in another app counts too.
        if let Some(now) = cx.read_clipboard(ClipboardKind::Standard).and_then(|c| c.text()).filter(|t| !clips.contains(t)) {
            clips.insert(0, now);
        }
        let items: Vec<Item> = clips
            .into_iter()
            .map(|text| {
                let lines = text.lines().count();
                let shown = text.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().trim().chars().take(120).collect::<String>();
                let act = Self::later(cx, move |_, window, cx| {
                    cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(text.clone()));
                    // After the popup has given the keyboard back.
                    window.defer(cx, |window, cx| window.dispatch_action(Box::new(crate::editor::Paste), cx));
                });
                Item { mono: true, right: if lines > 1 { format!("{lines} lines") } else { String::new() }, ..item(glyph("file"), shown, "", act) }
            })
            .collect();
        if items.is_empty() {
            return self.show_toast("Nothing has been copied yet".into(), false, cx);
        }
        self.pick("Paste from History", "Filter", vec![], 0, "", 700., fixed(items), window, cx);
    }

    /// Files outside any project, for trying things. They stay until deleted.
    pub fn scratch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut old: Vec<PathBuf> = std::fs::read_dir(scratch_dir()).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
        old.sort_by_key(|p| std::cmp::Reverse(p.metadata().and_then(|m| m.modified()).ok()));
        let packs = self.project.read(cx).packs.clone();
        let mut items: Vec<Item> = Vec::new();
        for m in packs.installed() {
            let Some(extension) = m.extensions.first().cloned() else { continue };
            let badge = m.clone();
            items.push(item(Rc::new(move |cx| file_badge(Some(&badge), cx)), format!("New {} scratch", m.name), "", Self::later(cx, move |w, window, cx| w.new_scratch(&extension, window, cx))));
        }
        items.insert(0, item(glyph("file"), "New text scratch", "", Self::later(cx, |w, window, cx| w.new_scratch("txt", window, cx))));
        let kept = old.into_iter().take(30).map(|path| {
            let manifest = packs.for_path(&path);
            let first = std::fs::read_to_string(&path).unwrap_or_default().lines().find(|l| !l.trim().is_empty()).unwrap_or("empty").trim().chars().take(70).collect::<String>();
            let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
            item(Rc::new(move |cx| file_badge(manifest.as_deref(), cx)), name, first, Self::later(cx, move |w, window, cx| w.open_path(&path, None, false, window, cx)))
        });
        let kept: Vec<Item> = kept.collect();
        items.splice(0..0, kept);
        self.pick("Scratch Files", "Filter, or name a language", vec![], 0, "", 560., fixed(items), window, cx);
    }

    fn new_scratch(&mut self, extension: &str, window: &mut Window, cx: &mut Context<Self>) {
        // What is selected is usually what one wants to try.
        let text = self.active_editor().map(|e| e.read(cx).selected_text(cx)).unwrap_or_default();
        self.scratch_with(extension, text, window, cx);
    }

    pub fn scratch_with(&mut self, extension: &str, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let dir = scratch_dir();
        let _ = std::fs::create_dir_all(&dir);
        let free = (1..).map(|n| dir.join(format!("scratch-{n}.{extension}"))).find(|p| !p.exists()).unwrap();
        match std::fs::write(&free, text) {
            Ok(()) => self.open_path(&free, None, false, window, cx),
            Err(error) => self.show_toast(format!("{error}"), true, cx),
        }
    }

    // ---------------------------------------------------------------- reading code

    pub fn show_todos(&mut self, cx: &mut Context<Self>) {
        let project = self.project.read(cx);
        let Some(index) = project.index.clone() else { return };
        let unsaved = project.unsaved();
        let query = TextQuery { pattern: r"\b(TODO|FIXME|HACK|XXX)\b".into(), regex: true, case_sensitive: true, ..Default::default() };
        let root = index.root.clone();
        let work = cx.background_executor().spawn(async move { index.search(&query, &unsaved, 3000, &Default::default()) });
        cx.spawn(async move |this, cx| {
            let found = work.await;
            let _ = this.update(cx, |this, cx| {
                let hits = found.map(|f| f.0).unwrap_or_default();
                if hits.is_empty() {
                    return this.show_toast("Nothing left to do: no TODO, FIXME, HACK or XXX in this project".into(), false, cx);
                }
                let hits: Vec<_> = hits.into_iter().map(|h| crate::panels::Hit { path: root.join(&h.path), start: Position { line: h.line, column: h.range.start as u32 }, text: h.text, range: h.range }).collect();
                this.find.update(cx, |f, cx| f.show("TODO comments".into(), hits, cx));
                this.show_tool(Tool::Find, cx);
            });
        })
        .detach();
    }

    /// The declaration's own code in a popup, without leaving the place.
    pub fn peek_definition(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else { return };
        let (buffer, head) = (editor.read(cx).buffer.clone(), editor.read(cx).head());
        let task = self.project.update(cx, |p, cx| p.locate("textDocument/definition", &buffer, head, cx));
        cx.spawn(async move |this, cx| {
            let found = task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(place) = found.into_iter().next() else { return this.show_toast("No declaration found here".into(), false, cx) };
                let project = this.project.read(cx);
                let name = project.packs.for_path(&place.path).map(|m| m.id.clone()).unwrap_or_default();
                let text = project.buffer(&place.path).map(|b| b.read(cx).text().to_string()).or_else(|| std::fs::read_to_string(&place.path).ok()).unwrap_or_default();
                let shown = project.relative(&place.path);
                // Read here rather than from the index, which knows nothing of libraries.
                let end = project.packs.load_for_path(&place.path).and_then(|pack| {
                    let tree = phoenix_core::syntax::parse(&pack, &text, None)?;
                    phoenix_core::syntax::symbols(&pack, &tree, &text).into_iter().find(|s| s.line == place.start.line).map(|s| s.end_line)
                });
                let from = place.start.line as usize;
                let to = end.map_or(from, |e| e as usize).max(from).min(from + 40);
                let lines: Vec<&str> = text.lines().collect();
                // Comments directly above say what it is for.
                let above = lines[..from.min(lines.len())].iter().rev().take_while(|l| ["//", "#", "/*", "*", "--"].iter().any(|c| l.trim_start().starts_with(c))).take(6).count();
                let code = lines.get(from - above..(to + 1).min(lines.len())).unwrap_or_default().join("\n");
                let text = format!("```{name}\n{code}\n```\n\n{shown}:{}", from + 1);
                editor.update(cx, |e, cx| {
                    e.card = Some(Card::Doc { at: head, text });
                    cx.notify();
                });
            });
        })
        .detach();
    }
}
