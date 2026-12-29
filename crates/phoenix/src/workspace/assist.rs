//! Small jobs for the user's own agent, where the answer belongs in the editor rather than in a conversation.
//!
//! Each goes to a fresh session that may not run commands or touch files, and carries only the text it needs. The
//! answer is put where it can be read, changed and undone. Longer work goes to the Agent window, which can use
//! the project.
use super::*;
use crate::editor::Card;
use phoenix_core::acp::Agent;

/// Enough for a careful answer without sending a whole history.
const LONGEST: usize = 60_000;

fn cut(text: &str, most: usize) -> String {
    if text.len() <= most {
        return text.to_string();
    }
    let end = (0..=most).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0);
    format!("{}\n[… {} more characters left out]", &text[..end], text.len() - end)
}

/// Agents like to wrap code in a fence, and to say something around it. Only the code is wanted.
fn code_of(answer: &str) -> String {
    let mut inside = None;
    for (at, line) in answer.match_indices("```") {
        let after = at + line.len();
        match inside {
            None => inside = answer[after..].find('\n').map(|n| after + n + 1),
            Some(start) if start <= at => return answer[start..at].trim_end_matches('\n').to_string(),
            _ => {}
        }
    }
    answer.trim_matches('\n').to_string()
}

impl Workspace {
    /// Asks quietly and hands over the answer. Says so in the status bar meanwhile.
    pub(super) fn ask_quietly(&mut self, doing: &str, prompt: String, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, String, &mut Context<Self>) + 'static) {
        let Some(spec) = self.agent.read(cx).chosen() else {
            self.show_tool(Tool::Agent, cx);
            return self.show_toast("Choose an agent first. It is used for this too.".into(), false, cx);
        };
        if self.assisting.is_some() {
            return self.show_toast("One thing at a time: the agent is still busy".into(), false, cx);
        }
        let root = self.project.read(cx).root.clone().unwrap_or_else(std::env::temp_dir);
        self.assisting = Some(format!("{} {doing}…", spec.name));
        let work = cx.background_executor().spawn(async move { Agent::ask_once(spec, &root, &prompt, Duration::from_secs(120)) });
        self.assist = cx.spawn(async move |this, cx| {
            let answer = work.await;
            let _ = this.update(cx, |this, cx| {
                this.assisting = None;
                match answer {
                    Ok(answer) => then(this, answer, cx),
                    Err(error) => this.show_toast(format!("{error:#}"), true, cx),
                }
                cx.notify();
            });
        });
        cx.notify();
    }

    /// Lets go of a quiet request. Its answer is not used.
    pub fn stop_assisting(&mut self, cx: &mut Context<Self>) {
        self.assist = Task::ready(());
        self.assisting = None;
        cx.notify();
    }

    // ---------------------------------------------------------------- commits

    pub fn write_commit_message(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.project.read(cx).repo.clone() else { return };
        let paths = self.commit.read(cx).chosen(cx);
        if paths.is_empty() {
            return self.show_toast("Choose what to commit first".into(), false, cx);
        }
        let git = move |args: &[&str], paths: &[String]| {
            let out = std::process::Command::new("git").arg("-C").arg(&repo.root).args(args).args(paths).output();
            out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
        };
        let work = cx.background_executor().spawn(async move {
            let mut diff = git(&["diff", "HEAD", "--no-color", "--no-ext-diff", "--"], &paths);
            let new = git(&["ls-files", "--others", "--exclude-standard", "--"], &paths);
            if !new.is_empty() {
                diff.push_str(&format!("\nNew files:\n{new}"));
            }
            (diff, git(&["log", "-12", "--format=%s"], &[]))
        });
        cx.spawn(async move |this, cx| {
            let (diff, before) = work.await;
            let _ = this.update(cx, |this, cx| {
                let prompt = format!(
                    "Write the message for this Git commit. Answer with the message only, no quotes and no explanation.\n\nFirst a subject of at most 70 characters that says what changes for someone reading the history. Add a blank line and a short body only if the reason is not obvious from the subject. Write it the way this project does; its latest subjects are:\n{before}\nThe change:\n{}",
                    cut(&diff, LONGEST)
                );
                this.ask_quietly("is writing the message", prompt, cx, |this, answer, cx| {
                    let answer = if answer.contains("```") { code_of(&answer) } else { answer };
                    let field = this.commit.read(cx).message.clone();
                    field.update(cx, |m, cx| {
                        m.set_value(answer.trim(), cx);
                        m.selections = vec![crate::buffer::Selection::caret(answer.trim().len())];
                    });
                    this.show_tool(Tool::Commit, cx);
                });
            });
        })
        .detach();
    }

    // ---------------------------------------------------------------- code

    /// The lines the selection touches, and the file with them marked.
    fn selected_lines(&self, cx: &App) -> Option<(Entity<crate::buffer::Buffer>, std::ops::Range<usize>, String)> {
        let editor = self.active_editor()?.read(cx);
        let buffer = editor.buffer.read(cx);
        let range = editor.selections.last()?.range();
        let (from, to) = (buffer.position(range.start).line, buffer.position(range.end).line);
        let span = buffer.line_range(from as usize).start..buffer.line_range(to as usize).end;
        let text = buffer.text();
        // Near code matters most, so a long file is cut around the place.
        let near = |at: usize| (0..=at).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0);
        let (start, end) = (near(span.start.saturating_sub(LONGEST / 2)), near((span.end + LONGEST / 2).min(text.len())));
        let name = buffer.path.as_ref().map(|p| self.project.read(cx).relative(p)).unwrap_or_default();
        let marked = format!("File: {name}\n```\n{}<<<<<<BEGIN\n{}\nEND>>>>>>{}\n```", &text[start..span.start], &text[span.clone()], &text[span.end..end]);
        Some((editor.buffer.clone(), span, marked))
    }

    /// Says in words what should happen to the selected lines.
    pub fn edit_with_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.agent.read(cx).chosen().is_none() {
            return self.ask_quietly("", String::new(), cx, |_, _, _| {});
        }
        let Some((buffer, span, marked)) = self.selected_lines(cx) else { return self.show_toast("Open a file first".into(), false, cx) };
        let version = buffer.read(cx).version;
        let title = if buffer.read(cx).text()[span.clone()].trim().is_empty() { "What should be written here?" } else { "What should change in these lines?" };
        self.prompt(title, "", "Change", window, cx, move |w, wish, _, cx| {
            if wish.trim().is_empty() {
                return;
            }
            let prompt = format!(
                "Change the code between <<<<<<BEGIN and END>>>>>> as asked. Answer with the new code for exactly that part in one fenced block and nothing else. Keep its indentation and the style of the file. Do not repeat the code around it.\n\nWhat is asked: {}\n\n{marked}",
                wish.trim()
            );
            let (buffer, span) = (buffer.clone(), span.clone());
            w.ask_quietly("is changing the code", prompt, cx, move |w, answer, cx| {
                if buffer.read(cx).version != version {
                    // Offsets no longer fit. Nothing is lost: the answer can be pasted.
                    cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(code_of(&answer)));
                    return w.show_toast("The file changed meanwhile, so the answer was copied instead".into(), false, cx);
                }
                let new = code_of(&answer);
                buffer.update(cx, |b, cx| {
                    b.edit(vec![(span.clone(), new)], &[], false, cx);
                });
                w.show_toast("Changed. Undo takes it back.".into(), false, cx);
            });
        });
    }

    /// What the selected code does, in a popup beside it.
    pub fn explain_with_agent(&mut self, cx: &mut Context<Self>) {
        let (Some(editor), Some((_, _, marked))) = (self.active_editor(), self.selected_lines(cx)) else { return };
        let head = editor.read(cx).head();
        let problems: Vec<String> = {
            let e = editor.read(cx);
            let line = e.position(cx).line;
            e.buffer.read(cx).diagnostics.iter().filter(|d| d.start.line <= line && line <= d.end.line).map(|d| d.message.clone()).collect()
        };
        let about = if problems.is_empty() { "Explain the code between <<<<<<BEGIN and END>>>>>>: what it is for, and anything about it that is easy to miss.".to_string() } else { format!("Explain this problem in the marked code and how to solve it: {}", problems.join("; ")) };
        let prompt = format!("{about} Use at most 120 words of plain Markdown. The reader knows the language.\n\n{marked}");
        self.ask_quietly("is reading", prompt, cx, move |_, answer, cx| {
            editor.update(cx, |e, cx| {
                e.card = Some(Card::Doc { at: head, text: answer });
                cx.notify();
            });
        });
    }

    // ---------------------------------------------------------------- for the Agent window

    pub fn review_with_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.project.read(cx).git.changes.is_empty() {
            return self.show_toast("There are no changes to review".into(), false, cx);
        }
        let text = "Review my uncommitted changes. Look at the diff against HEAD and at the code around it. List only real problems: bugs, missed cases, things that break callers. For each give the file and line, what goes wrong, and the fix. Change nothing. If it is fine, say so in one sentence.";
        self.ask_in_window(text.into(), window, cx);
    }

    /// Hands the output of the run on show to the agent.
    pub fn fix_run_with_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(run) = self.runs.get(self.run) else { return self.show_toast("Run something first".into(), false, cx) };
        let output = run.read(cx).contents();
        let lines: Vec<&str> = output.lines().filter(|l| !l.trim().is_empty()).collect();
        let tail = lines[lines.len().saturating_sub(120)..].join("\n");
        let name = run.read(cx).title.clone();
        self.ask_in_window(format!("\"{name}\" failed. Find the cause in the project and fix it. The end of its output:\n\n```\n{}\n```", cut(&tail, 12_000)), window, cx);
    }

    fn ask_in_window(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.show_tool(Tool::Agent, cx);
        if self.agent.read(cx).chosen().is_none() {
            return self.show_toast("Choose an agent first".into(), false, cx);
        }
        self.agent.update(cx, |a, cx| a.ask_about(text, Vec::new(), cx));
        let focus = self.agent.read(cx).input.read(cx).focus.clone();
        window.focus(&focus, cx);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn takes_only_the_code() {
        assert_eq!(super::code_of("Here you go:\n```go\n\tx := 1\n\ty := 2\n```\nDone."), "\tx := 1\n\ty := 2");
        assert_eq!(super::code_of("\tx := 1\n"), "\tx := 1");
        assert!(super::cut(&"é".repeat(100), 21).starts_with(&"é".repeat(10)));
    }
}
