//! Commands, their shortcuts and the menu bar. Two sets to begin with, and the user's own on top.
use crate::{agent, database, editor, grid, merge_view, picker, terminal};
use gpui::*;

/// Opens or closes the tool with this number on the left or the right side, counted from the top.
#[derive(Clone, PartialEq, Debug, serde::Deserialize, schemars::JsonSchema, Action)]
#[action(namespace = phoenix)]
#[serde(deny_unknown_fields)]
pub struct PickTool {
    pub at: usize,
    pub right: bool,
}

/// Uses the part of the title bar with this number.
#[derive(Clone, PartialEq, Debug, serde::Deserialize, schemars::JsonSchema, Action)]
#[action(namespace = phoenix)]
#[serde(deny_unknown_fields)]
pub struct PickFromBar {
    pub at: usize,
}

/// The key that shows the numbers while it is held.
pub const HOLD: &str = if cfg!(target_os = "macos") { "⌘" } else { "Ctrl" };
/// With it, the numbers of the title bar.
pub const HOLD_BAR: &str = if cfg!(target_os = "macos") { "⌥" } else { "Alt" };
/// With it, those of the right side. Not Shift on a Mac, where the system takes pictures with it.
pub const HOLD_RIGHT: &str = if cfg!(target_os = "macos") { "⌃" } else { "Shift" };

/// Names of commands from before 0.8, for settings and Vim mappings that still use them.
pub fn current_name(name: &str) -> &str {
    match name {
        "Search Everywhere" => "Find Anything",
        "Find Action" => "Find Command",
        "Show Context Actions" => "Show Fixes",
        "Reformat Code" => "Format Code",
        "Optimize Imports" => "Organize Imports",
        "Recent Locations" => "Recent Places",
        other => other,
    }
}

actions!(
    phoenix,
    [
        About, Quit, CloseWindow, OpenFolder, OpenFile, Preferences, FindAnything, GoToType, GoToFile, GoToSymbol, FindCommand, RecentFiles,
        FindInFiles, FileStructure, GoToDeclaration, GoToImplementation, GoToTypeDeclaration, FindUsages, Rename, ShowActions, ReformatCode,
        OptimizeImports, RunSelected, DebugSelected, RunHere, DebugHere, ChooseRun, StopRun, Save, SaveAll, CloseTab, ReopenTab, NextEditorTab,
        PreviousEditorTab, GoBack, GoForward, GoToLine, FindInFile, ReplaceInFile, FindNext, FindPrevious, CommitChanges, Push, Pull, Branches,
        ShowDiff, Annotate, FileHistory, ProjectTool, CommitTool, StructureTool, FindTool, RunTool, DebugTool, ProblemsTool, GitTool, TerminalTool,
        AgentTool, ToggleBreakpoint, Resume, StepOver, StepInto, StepOut, SplitRight, ToggleTheme, AskAgent, HideTools, MinimizeWindow, CloseToolWindow, LanguagePacks, Engines,
        BiggerText, SmallerText, NewTerminal, SelectInProject, Fetch, MergeBranch, RebaseBranch, Stash, StashChosen, Unstash, ResolveConflicts, ResolveKnown, UndoGit, RedoGit, EditHistory, LineHistory, CleanBranches, ApplyPatch, CompareWithBranch,
        CompareWithRevision, CompareWithClipboard, CompareWithFile, SplitDown, Unsplit, NextSplit, NewProjectWindow, MoveToNewWindow, SaveLayout, SwitchLayout, Themes, TogglePreview, DatabaseTool, PluginsPage, ProfileSelected, OpenProfile, RunCoverage, ClearMarks,
        AttachToProcess, RunToCursor, EditBreakpoint, MuteBreakpoints, EvaluateExpression, IndexActivity, PauseIndexing, CheckUpdates, Licences, ManageProjects, NextProject, PreviousProject, CloseProject, Worktrees, CheckAllFiles, LocalHistory, ToggleBookmark, Bookmarks, RecentLocations, PasteFromHistory, Scratch, Todos, PeekDefinition, WriteCommitMessage, EditWithAgent, ExplainWithAgent, ReviewWithAgent, FixRunWithAgent
    ]
);

/// Everything Find Command lists: (where it belongs, name, action).
pub fn commands() -> Vec<(&'static str, &'static str, Box<dyn Action>)> {
    macro_rules! list {
        ($($group:literal, $name:literal, $action:expr;)*) => { vec![$(($group, $name, Box::new($action) as Box<dyn Action>)),*] };
    }
    list![
        "Navigate", "Find Anything", FindAnything;
        "Navigate", "Go to Type", GoToType;
        "Navigate", "Go to File", GoToFile;
        "Navigate", "Go to Symbol", GoToSymbol;
        "Navigate", "Find Command", FindCommand;
        "Navigate", "Recent Files", RecentFiles;
        "Navigate", "Recent Places", RecentLocations;
        "Navigate", "Toggle Bookmark", ToggleBookmark;
        "Navigate", "Bookmarks", Bookmarks;
        "Navigate", "TODO Comments", Todos;
        "Navigate", "Peek at Declaration", PeekDefinition;
        "Navigate", "File Structure", FileStructure;
        "Navigate", "Go to Declaration", GoToDeclaration;
        "Navigate", "Go to Implementation", GoToImplementation;
        "Navigate", "Go to Type Declaration", GoToTypeDeclaration;
        "Navigate", "Find Usages", FindUsages;
        "Navigate", "Go to Line", GoToLine;
        "Navigate", "Back", GoBack;
        "Navigate", "Forward", GoForward;
        "Navigate", "Next Problem", editor::NextProblem;
        "Navigate", "Previous Problem", editor::PreviousProblem;
        "Navigate", "Next Change", editor::NextChange;
        "Navigate", "Previous Change", editor::PreviousChange;
        "Navigate", "Select Open File in Project", SelectInProject;
        "Edit", "Find", FindInFile;
        "Edit", "Replace", ReplaceInFile;
        "Edit", "Find in Files", FindInFiles;
        "Edit", "Extend Selection", editor::ExtendSelection;
        "Edit", "Shrink Selection", editor::ShrinkSelection;
        "Edit", "Add Next Occurrence to Selection", editor::SelectNextOccurrence;
        "Edit", "Select All Occurrences", editor::SelectAllOccurrences;
        "Edit", "Duplicate Line or Selection", editor::Duplicate;
        "Edit", "Delete Line", editor::DeleteLine;
        "Edit", "Join Lines", editor::JoinLines;
        "Edit", "Sort Lines", editor::SortLines;
        "Edit", "Paste from History", PasteFromHistory;
        "Edit", "Move Line Up", editor::MoveLineUp;
        "Edit", "Move Line Down", editor::MoveLineDown;
        "Edit", "Comment with Line Comment", editor::ToggleComment;
        "Edit", "Toggle Case", editor::ToggleCase;
        "Edit", "Fold or Unfold", editor::ToggleFold;
        "Edit", "Fold All", editor::FoldAll;
        "Edit", "Unfold All", editor::UnfoldAll;
        "Code", "Show Fixes", ShowActions;
        "Code", "Format Code", ReformatCode;
        "Code", "Organize Imports", OptimizeImports;
        "Code", "Rename", Rename;
        "Code", "Check Syntax of All Files", CheckAllFiles;
        "Code", "Complete Code", editor::Complete;
        "Code", "Quick Documentation", editor::QuickDoc;
        "Code", "Parameter Info", editor::ParameterInfo;
        "Run", "Run", RunSelected;
        "Run", "Debug", DebugSelected;
        "Run", "Run What Is Under the Caret", RunHere;
        "Run", "Debug What Is Under the Caret", DebugHere;
        "Run", "Choose What to Run", ChooseRun;
        "Run", "Stop", StopRun;
        "Run", "Profile", ProfileSelected;
        "Run", "Open Profile", OpenProfile;
        "Run", "Run Tests with Coverage", RunCoverage;
        "Run", "Clear Costs and Coverage from the Editor", ClearMarks;
        "Run", "Attach to Process", AttachToProcess;
        "Run", "Toggle Breakpoint", ToggleBreakpoint;
        "Run", "Edit Breakpoint", EditBreakpoint;
        "Run", "Ignore All Breakpoints", MuteBreakpoints;
        "Run", "Run to Cursor", RunToCursor;
        "Run", "Evaluate Expression", EvaluateExpression;
        "Run", "Resume", Resume;
        "Run", "Step Over", StepOver;
        "Run", "Step Into", StepInto;
        "Run", "Step Out", StepOut;
        "Git", "Commit", CommitChanges;
        "Git", "Push", Push;
        "Git", "Update Project", Pull;
        "Git", "Branches", Branches;
        "Git", "Fetch", Fetch;
        "Git", "Merge", MergeBranch;
        "Git", "Rebase", RebaseBranch;
        "Git", "Resolve Conflicts", ResolveConflicts;
        "Git", "Settle Conflicts with One Answer", ResolveKnown;
        "Git", "Undo Git Command", UndoGit;
        "Git", "Redo Git Command", RedoGit;
        "Git", "Edit History", EditHistory;
        "Git", "Stash Changes", Stash;
        "Git", "Stash Ticked Files", StashChosen;
        "Git", "Unstash Changes", Unstash;
        "Git", "Show Diff", ShowDiff;
        "Git", "Compare with Branch", CompareWithBranch;
        "Git", "Compare with Revision", CompareWithRevision;
        "Git", "Compare with Clipboard", CompareWithClipboard;
        "Git", "Compare with File", CompareWithFile;
        "Git", "Annotate with Git Blame", Annotate;
        "Git", "Show File History", FileHistory;
        "Git", "Show History of Selected Lines", LineHistory;
        "Git", "Apply Patch from Clipboard", ApplyPatch;
        "Git", "Clean Up Finished Branches", CleanBranches;
        "Database", "Run Statement at the Caret", database::RunStatement;
        "Database", "Stop the Running Statement", database::StopStatement;
        "Database", "Query History", database::QueryHistory;
        "Database", "Send Changes to the Database", database::SubmitChanges;
        "Agent", "Ask Agent About Selection", AskAgent;
        "Agent", "Change Lines with Agent", EditWithAgent;
        "Agent", "Explain with Agent", ExplainWithAgent;
        "Agent", "Write Commit Message with Agent", WriteCommitMessage;
        "Agent", "Review Changes with Agent", ReviewWithAgent;
        "Agent", "Fix the Failed Run with Agent", FixRunWithAgent;
        "View", "Project", ProjectTool;
        "View", "Commit Window", CommitTool;
        "View", "Structure", StructureTool;
        "View", "Find Window", FindTool;
        "View", "Run Window", RunTool;
        "View", "Debug Window", DebugTool;
        "View", "Problems", ProblemsTool;
        "View", "Git Log", GitTool;
        "View", "Terminal", TerminalTool;
        "View", "New Terminal", NewTerminal;
        "View", "Agent", AgentTool;
        "View", "Database", DatabaseTool;
        "View", "Minimize Tool Window", MinimizeWindow;
        "View", "Close Tool Window", CloseToolWindow;
        "View", "Hide or Restore All Tool Windows", HideTools;
        "View", "Next Tab", NextEditorTab;
        "View", "Previous Tab", PreviousEditorTab;
        "View", "Split Right", SplitRight;
        "View", "Split Down", SplitDown;
        "View", "Go to Next Split", NextSplit;
        "View", "Join All Splits", Unsplit;
        "View", "Move Tab to New Window", MoveToNewWindow;
        "View", "New Window for This Project", NewProjectWindow;
        "View", "Save Layout", SaveLayout;
        "View", "Switch Layout", SwitchLayout;
        "View", "Switch Between Light and Dark", ToggleTheme;
        "View", "Themes", Themes;
        "View", "Source, Both or Preview", TogglePreview;
        "View", "Increase Font Size", BiggerText;
        "View", "Decrease Font Size", SmallerText;
        "View", "What the Index Did", IndexActivity;
        "View", "Pause or Continue Indexing", PauseIndexing;
        "View", "What Is Using Memory", Engines;
        "File", "Manage Projects", ManageProjects;
        "File", "Next Project", NextProject;
        "File", "Previous Project", PreviousProject;
        "File", "Close Project", CloseProject;
        "File", "Open Worktree", Worktrees;
        "File", "Open Folder", OpenFolder;
        "File", "Open File", OpenFile;
        "File", "Scratch Files", Scratch;
        "File", "Local History", LocalHistory;
        "File", "Save", Save;
        "File", "Save All", SaveAll;
        "File", "Close Tab", CloseTab;
        "File", "Reopen Closed Tab", ReopenTab;
        "File", "Check for Updates", CheckUpdates;
        "View", "Open Source Licences", Licences;
        "File", "Language Packs", LanguagePacks;
        "File", "Plugins", PluginsPage;
        "File", "Settings", Preferences;
    ]
}

/// Command on macOS, Control elsewhere.
macro_rules! cmd {
    ($key:literal) => {
        if cfg!(target_os = "macos") { concat!("cmd-", $key) } else { concat!("ctrl-", $key) }
    };
}

/// What VS Code uses where it differs, by command. `cmd` becomes Control away from the Mac.
const VS_CODE: &[(&str, &[&str])] = &[
    ("Go to File", &["cmd-p"]),
    ("Find Command", &["cmd-shift-p"]),
    ("Go to Symbol", &["cmd-t"]),
    ("File Structure", &["cmd-shift-o"]),
    ("Go to Line", &["ctrl-g"]),
    ("Go to Declaration", &["f12"]),
    ("Go to Implementation", &["cmd-f12"]),
    ("Find Usages", &["shift-f12"]),
    ("Rename", &["f2"]),
    ("Next Problem", &["f8"]),
    ("Previous Problem", &["shift-f8"]),
    ("Show Fixes", &["cmd-.", "alt-enter"]),
    ("Format Code", &["alt-shift-f"]),
    ("Find in Files", &["cmd-shift-f"]),
    ("Replace", &["cmd-alt-f"]),
    ("Comment with Line Comment", &["cmd-/"]),
    ("Duplicate Line or Selection", &["alt-shift-down"]),
    ("Delete Line", &["cmd-shift-k"]),
    ("Move Line Up", &["alt-up"]),
    ("Move Line Down", &["alt-down"]),
    ("Add Next Occurrence to Selection", &["cmd-d"]),
    ("Select All Occurrences", &["cmd-shift-l"]),
    ("Join Lines", &["ctrl-j"]),
    ("Parameter Info", &["cmd-shift-space"]),
    ("Back", &["ctrl--"]),
    ("Forward", &["ctrl-shift--"]),
    ("Project", &["cmd-shift-e", "cmd-b"]),
    ("Commit Window", &["ctrl-shift-g"]),
    ("Problems", &["cmd-shift-m"]),
    ("Terminal", &["ctrl-`"]),
    ("Split Right", &["cmd-\\"]),
    ("Debug", &["f5"]),
    ("Run", &["ctrl-f5"]),
    ("Resume", &["f5"]),
    ("Toggle Breakpoint", &["f9"]),
    ("Step Over", &["f10"]),
    ("Step Into", &["f11"]),
    ("Step Out", &["shift-f11"]),
    ("Source, Both or Preview", &["cmd-shift-v"]),
    ("Manage Projects", &["ctrl-r"]),
];

/// Shortcuts of plugins, kept so that they survive a change of keymap: (keys, command).
#[derive(Default)]
pub struct PluginKeys(pub Vec<(String, crate::plugins::PluginCommand)>);
impl Global for PluginKeys {}

pub fn system() -> OperatingSystem {
    if cfg!(target_os = "macos") { OperatingSystem::Mac } else { OperatingSystem::Linux }
}

fn here(keys: &str) -> String {
    if cfg!(target_os = "macos") { keys.to_string() } else { keys.replace("cmd", "ctrl") }
}

/// The shortcuts a command has beyond the built-in ones: the user's own, else those of the chosen set.
fn chosen(name: &str, settings: &crate::settings::Settings) -> Option<Vec<String>> {
    if let Some(own) = settings.keys.get(name) {
        return Some(own.clone());
    }
    let set = if settings.keymap == "VS Code" { VS_CODE } else { &[] };
    set.iter().find(|c| c.0 == name).map(|c| c.1.iter().map(|k| here(k)).collect())
}

/// Whether two shortcuts could be meant at the same moment. Lists, tables and the terminal have their own keys.
fn shared(binding: &KeyBinding) -> bool {
    binding.predicate().is_none_or(|p| {
        let text = p.to_string();
        !["Picker", "Grid", "Terminal", "Merge", "Table", "Console", "Composer", "Tree", "Projects", "Diff", "History"].iter().any(|own| text.contains(own) && !text.contains(&format!("!{own}")))
    })
}

/// Commands that already answer to these keys in the editor or the window.
pub fn users_of(keys: &str, but: &str, cx: &App) -> Vec<&'static str> {
    let wanted: Vec<Keystroke> = keys.split_whitespace().filter_map(|k| Keystroke::parse_with_os(k, system()).ok()).collect();
    let map = cx.key_bindings();
    let map = map.borrow();
    let mut out: Vec<&'static str> = commands()
        .into_iter()
        .filter(|(_, name, action)| *name != but && map.bindings_for_action(&**action).any(|b| shared(b) && same(b, &wanted)))
        .map(|c| c.1)
        .collect();
    out.dedup();
    out
}

fn same(binding: &KeyBinding, keys: &[Keystroke]) -> bool {
    let own = binding.keystrokes();
    own.len() == keys.len() && own.iter().zip(keys).all(|(a, b)| a.inner().modifiers == b.modifiers && a.inner().key == b.key)
}

pub fn bind(cx: &mut App) {
    let mut keys = built_in();
    let settings = crate::settings::Settings::of(cx).clone();
    let mut own = Vec::new();
    for (_, name, action) in commands() {
        let Some(wanted) = chosen(name, &settings) else { continue };
        // The command keeps working where it did, only by other keys.
        let place = keys.iter().find(|b| b.action().partial_eq(&*action)).and_then(|b| b.predicate());
        keys.retain(|b| !(shared(b) && b.action().partial_eq(&*action)));
        for text in wanted {
            match KeyBinding::load(&text, action.boxed_clone(), place.clone(), false, None, cx) {
                Ok(binding) => own.push(binding),
                Err(_) => log::warn!("settings.toml: {text:?} is not a shortcut"),
            }
        }
    }
    // A key does one thing: what the user chose, not what it did before.
    for binding in &own {
        let wanted: Vec<Keystroke> = binding.keystrokes().iter().map(|k| k.inner().clone()).collect();
        keys.retain(|b| !(shared(b) && same(b, &wanted)));
    }
    let plugins: Vec<_> = cx.try_global::<PluginKeys>().map(|p| p.0.clone()).unwrap_or_default();
    let place = KeyBindingContextPredicate::parse("Workspace").ok().map(std::rc::Rc::new);
    for (text, command) in plugins {
        match KeyBinding::load(&here(&text), Box::new(command), place.clone(), false, None, cx) {
            Ok(binding) => keys.push(binding),
            Err(_) => log::warn!("{text:?} is not a shortcut"),
        }
    }
    cx.clear_key_bindings();
    // The ones written the usual way come last, because the last one is what menus and tips show.
    let typed: Vec<KeyBinding> = keys.iter().chain(&own).filter_map(|b| as_typed(b, cx)).collect();
    cx.bind_keys(typed);
    cx.bind_keys(keys);
    cx.bind_keys(own);
}

/// What Shift makes of a sign on a US keyboard.
fn with_shift(key: &str) -> Option<&'static str> {
    const PLAIN: &str = "`1234567890-=[]\\;',./";
    const SHIFTED: [&str; 21] = ["~", "!", "@", "#", "$", "%", "^", "&", "*", "(", ")", "_", "+", "{", "}", "|", ":", "\"", "<", ">", "?"];
    (key.len() == 1).then(|| PLAIN.find(key)).flatten().map(|at| SHIFTED[at])
}

/// macOS reports Command+Shift+[ as Command+{, so a shortcut written with Shift and a sign would never match.
pub fn typed_form(keys: &[Keystroke]) -> Option<Vec<Keystroke>> {
    let mut changed = false;
    let out = keys.iter().map(|k| match with_shift(&k.key).filter(|_| k.modifiers.shift) {
        Some(sign) => {
            changed = true;
            Keystroke { key: sign.into(), key_char: None, modifiers: Modifiers { shift: false, ..k.modifiers } }
        }
        None => k.clone(),
    });
    let out = out.collect();
    changed.then_some(out)
}

pub fn strokes(binding: &KeyBinding) -> Vec<Keystroke> {
    binding.keystrokes().iter().map(|k| k.inner().clone()).collect()
}

fn as_typed(binding: &KeyBinding, cx: &App) -> Option<KeyBinding> {
    let text = typed_form(&strokes(binding))?.iter().map(|k| k.unparse(system())).collect::<Vec<_>>().join(" ");
    KeyBinding::load(&text, binding.action().boxed_clone(), binding.predicate(), false, None, cx).ok()
}

fn built_in() -> Vec<KeyBinding> {
    let e = Some("Editor");
    let code = Some("Editor && code");
    let mut keys = vec![
        KeyBinding::new("left", editor::Left, e),
        KeyBinding::new("right", editor::Right, e),
        KeyBinding::new("up", editor::Up, None),
        KeyBinding::new("down", editor::Down, None),
        KeyBinding::new("left", editor::Left, Some("Tree")),
        KeyBinding::new("right", editor::Right, Some("Tree")),
        KeyBinding::new("enter", editor::Newline, Some("Tree")),
        KeyBinding::new("shift-left", editor::SelectLeft, e),
        KeyBinding::new("shift-right", editor::SelectRight, e),
        KeyBinding::new("shift-up", editor::SelectUp, e),
        KeyBinding::new("shift-down", editor::SelectDown, e),
        KeyBinding::new("home", editor::LineStart, e),
        KeyBinding::new("end", editor::LineEnd, e),
        KeyBinding::new("shift-home", editor::SelectLineStart, e),
        KeyBinding::new("shift-end", editor::SelectLineEnd, e),
        KeyBinding::new("pageup", editor::PageUp, None),
        KeyBinding::new("pagedown", editor::PageDown, None),
        KeyBinding::new(cmd!("a"), editor::SelectAll, e),
        KeyBinding::new("backspace", editor::Backspace, e),
        KeyBinding::new("shift-backspace", editor::Backspace, e),
        KeyBinding::new("delete", editor::Delete, e),
        KeyBinding::new("enter", editor::Newline, e),
        KeyBinding::new("shift-enter", editor::NewlineBelow, code),
        KeyBinding::new(cmd!("alt-enter"), editor::NewlineAbove, code),
        KeyBinding::new("tab", editor::Tab, e),
        KeyBinding::new("shift-tab", editor::Outdent, e),
        KeyBinding::new("escape", editor::Escape, None),
        KeyBinding::new(cmd!("z"), editor::Undo, e),
        KeyBinding::new(cmd!("shift-z"), editor::Redo, e),
        KeyBinding::new(cmd!("c"), editor::Copy, e),
        KeyBinding::new(cmd!("x"), editor::Cut, e),
        KeyBinding::new(cmd!("v"), editor::Paste, e),
        KeyBinding::new(cmd!("d"), editor::Duplicate, code),
        KeyBinding::new(cmd!("backspace"), editor::DeleteLine, code),
        KeyBinding::new(cmd!("/"), editor::ToggleComment, code),
        KeyBinding::new(cmd!("shift-u"), editor::ToggleCase, code),
        KeyBinding::new("alt-up", editor::ExtendSelection, code),
        KeyBinding::new("alt-down", editor::ShrinkSelection, code),
        KeyBinding::new("alt-shift-up", editor::MoveLineUp, code),
        KeyBinding::new("alt-shift-down", editor::MoveLineDown, code),
        KeyBinding::new(cmd!("alt-up"), editor::AddCaretAbove, code),
        KeyBinding::new(cmd!("alt-down"), editor::AddCaretBelow, code),
        KeyBinding::new(cmd!("p"), editor::ParameterInfo, code),
        KeyBinding::new("f1", editor::QuickDoc, code),
        KeyBinding::new("f2", editor::NextProblem, code),
        KeyBinding::new("shift-f2", editor::PreviousProblem, code),
        KeyBinding::new(cmd!("."), editor::ToggleFold, code),
        KeyBinding::new(cmd!("shift--"), editor::FoldAll, code),
        KeyBinding::new(cmd!("shift-="), editor::UnfoldAll, code),
        KeyBinding::new("alt-j", editor::SelectNextOccurrence, code),
        // Popups
        KeyBinding::new("tab", picker::NextTab, Some("Picker > Editor")),
        KeyBinding::new("shift-tab", picker::PreviousTab, Some("Picker > Editor")),
        // Agent
        KeyBinding::new("enter", agent::Send, Some("Composer > Editor")),
        KeyBinding::new("shift-enter", agent::NewLine, Some("Composer > Editor")),
        // Comparing and merging
        KeyBinding::new("f7", merge_view::NextConflict, Some("Merge || Diff")),
        KeyBinding::new("shift-f7", merge_view::PreviousConflict, Some("Merge || Diff")),
        KeyBinding::new(cmd!("alt-left"), merge_view::TakeOurs, Some("Merge")),
        KeyBinding::new(cmd!("alt-right"), merge_view::TakeTheirs, Some("Merge")),
        KeyBinding::new(cmd!("enter"), merge_view::FinishFile, Some("Merge")),
        KeyBinding::new(cmd!("enter"), crate::history_view::Apply, Some("History")),
        // Data
        KeyBinding::new("left", grid::CellLeft, Some("Grid")),
        KeyBinding::new("right", grid::CellRight, Some("Grid")),
        KeyBinding::new("shift-left", grid::GrowLeft, Some("Grid")),
        KeyBinding::new("shift-right", grid::GrowRight, Some("Grid")),
        KeyBinding::new("shift-up", grid::GrowUp, Some("Grid")),
        KeyBinding::new("shift-down", grid::GrowDown, Some("Grid")),
        KeyBinding::new("tab", grid::CellRight, Some("Grid")),
        KeyBinding::new("shift-tab", grid::CellLeft, Some("Grid")),
        KeyBinding::new(cmd!("home"), grid::FirstCell, Some("Grid")),
        KeyBinding::new(cmd!("end"), grid::LastCell, Some("Grid")),
        KeyBinding::new("enter", grid::EditCell, Some("Grid")),
        KeyBinding::new("f2", grid::EditCell, Some("Grid")),
        KeyBinding::new("delete", grid::ClearCell, Some("Grid")),
        KeyBinding::new("backspace", grid::ClearCell, Some("Grid")),
        KeyBinding::new(cmd!("alt-n"), grid::SetNull, Some("Grid")),
        KeyBinding::new(cmd!("c"), grid::CopyCells, Some("Grid")),
        KeyBinding::new(cmd!("enter"), database::SubmitChanges, Some("Table")),
        KeyBinding::new(cmd!("enter"), database::RunStatement, Some("Workspace && !Merge && !History")),
        KeyBinding::new(cmd!("alt-e"), database::QueryHistory, Some("Console")),
        // Terminal
        KeyBinding::new(if cfg!(target_os = "macos") { "cmd-c" } else { "ctrl-shift-c" }, terminal::CopyOutput, Some("Terminal")),
        KeyBinding::new(if cfg!(target_os = "macos") { "cmd-v" } else { "ctrl-shift-v" }, terminal::PasteInput, Some("Terminal")),
        // Workspace
        KeyBinding::new(cmd!("q"), Quit, None),
        KeyBinding::new(cmd!(","), Preferences, None),
        // A tap of Shift alone reaches the keymap as the key "shift", so this can be changed like any other shortcut.
        KeyBinding::new("shift shift", FindAnything, None),
        KeyBinding::new(cmd!("shift-o"), GoToFile, None),
        KeyBinding::new(cmd!("o"), GoToType, None),
        KeyBinding::new(cmd!("alt-o"), GoToSymbol, None),
        KeyBinding::new(cmd!("shift-a"), FindCommand, None),
        KeyBinding::new(cmd!("e"), RecentFiles, None),
        KeyBinding::new(cmd!("shift-f"), FindInFiles, None),
        KeyBinding::new(cmd!("f12"), FileStructure, None),
        KeyBinding::new(cmd!("b"), GoToDeclaration, code),
        KeyBinding::new(cmd!("alt-b"), GoToImplementation, code),
        KeyBinding::new(cmd!("shift-b"), GoToTypeDeclaration, code),
        KeyBinding::new("alt-f7", FindUsages, code),
        KeyBinding::new("shift-f6", Rename, code),
        KeyBinding::new("alt-enter", ShowActions, code),
        KeyBinding::new(cmd!("alt-l"), ReformatCode, code),
        KeyBinding::new(cmd!("s"), SaveAll, None),
        KeyBinding::new(cmd!("w"), CloseTab, None),
        KeyBinding::new(cmd!("shift-t"), ReopenTab, None),
        KeyBinding::new(cmd!("shift-]"), NextEditorTab, None),
        KeyBinding::new(cmd!("shift-["), PreviousEditorTab, None),
        KeyBinding::new(cmd!("["), GoBack, None),
        KeyBinding::new(cmd!("]"), GoForward, None),
        KeyBinding::new(cmd!("l"), GoToLine, code),
        KeyBinding::new(cmd!("f"), FindInFile, None),
        KeyBinding::new(cmd!("r"), ReplaceInFile, code),
        KeyBinding::new(cmd!("g"), FindNext, None),
        KeyBinding::new(cmd!("shift-g"), FindPrevious, None),
        KeyBinding::new("f3", FindNext, None),
        KeyBinding::new("shift-f3", FindPrevious, None),
        KeyBinding::new(cmd!("k"), CommitChanges, None),
        KeyBinding::new(cmd!("shift-k"), Push, None),
        KeyBinding::new(cmd!("t"), Pull, None),
        KeyBinding::new("alt-f12", TerminalTool, None),
        KeyBinding::new(cmd!("i"), AgentTool, None),
        KeyBinding::new(cmd!("shift-i"), AskAgent, None),
        KeyBinding::new(cmd!("\\"), EditWithAgent, code),
        KeyBinding::new(cmd!("f8"), ToggleBreakpoint, code),
        KeyBinding::new(cmd!("alt-r"), Resume, None),
        KeyBinding::new("f9", Resume, None),
        KeyBinding::new("f8", StepOver, None),
        KeyBinding::new("f7", StepInto, Some("Workspace")),
        KeyBinding::new("shift-f8", StepOut, None),
        KeyBinding::new("alt-f9", RunToCursor, None),
        KeyBinding::new("alt-f8", EvaluateExpression, None),
        KeyBinding::new(cmd!("shift-e"), RecentLocations, None),
        KeyBinding::new(cmd!("shift-v"), PasteFromHistory, code),
        KeyBinding::new(cmd!("shift-n"), Scratch, None),
        KeyBinding::new(cmd!("y"), PeekDefinition, code),
        KeyBinding::new("alt-space", PeekDefinition, code),
        KeyBinding::new("f11", ToggleBookmark, code),
        KeyBinding::new("shift-f11", Bookmarks, None),
        KeyBinding::new(cmd!("alt-p"), ManageProjects, None),
        KeyBinding::new(cmd!("alt-`"), NextProject, None),
        KeyBinding::new(cmd!("alt-]"), NextProject, None),
        KeyBinding::new(cmd!("alt-["), PreviousProject, None),
        KeyBinding::new(cmd!("shift-w"), CloseProject, None),
        KeyBinding::new(cmd!("enter"), crate::projects::OpenInNewWindow, Some("Projects")),
        KeyBinding::new(cmd!("alt-f5"), AttachToProcess, None),
        KeyBinding::new(cmd!("shift-f8"), EditBreakpoint, code),
        KeyBinding::new("shift-f10", RunSelected, None),
        KeyBinding::new("shift-f9", DebugSelected, None),
        KeyBinding::new(cmd!("f2"), StopRun, None),
        KeyBinding::new(cmd!("shift-f12"), HideTools, None),
        KeyBinding::new("shift-escape", MinimizeWindow, None),
        KeyBinding::new("shift-f4", MoveToNewWindow, None),
        KeyBinding::new("alt-tab", NextSplit, None),
        KeyBinding::new(cmd!("shift-p"), TogglePreview, None),
        KeyBinding::new(cmd!("="), BiggerText, None),
        KeyBinding::new(cmd!("-"), SmallerText, None),
        // After what the editor does with it: in a merge the fix is the suggestion.
        KeyBinding::new("alt-enter", merge_view::UseAnswer, Some("Merge")),
        KeyBinding::new("alt-enter", merge_view::UseAnswer, Some("Merge > Editor")),
    ];
    macro_rules! numbers {
        ($($at:literal $digit:literal),*) => {
            $(keys.push(KeyBinding::new(cmd!($digit), PickTool { at: $at, right: false }, None));)*
            $(keys.push(KeyBinding::new(if cfg!(target_os = "macos") { concat!("cmd-ctrl-", $digit) } else { concat!("ctrl-shift-", $digit) }, PickTool { at: $at, right: true }, None));)*
            $(keys.push(KeyBinding::new(if cfg!(target_os = "macos") { concat!("cmd-alt-", $digit) } else { concat!("ctrl-alt-", $digit) }, PickFromBar { at: $at }, None));)*
        };
    }
    numbers!(1 "1", 2 "2", 3 "3", 4 "4", 5 "5", 6 "6", 7 "7", 8 "8", 9 "9", 10 "0");
    // Shortcuts that rely on Control and Command being different keys.
    #[cfg(target_os = "macos")]
    keys.extend([
        KeyBinding::new("cmd-left", editor::LineStart, e),
        KeyBinding::new("cmd-right", editor::LineEnd, e),
        KeyBinding::new("cmd-shift-left", editor::SelectLineStart, e),
        KeyBinding::new("cmd-shift-right", editor::SelectLineEnd, e),
        KeyBinding::new("cmd-up", editor::DocStart, e),
        KeyBinding::new("cmd-down", editor::DocEnd, e),
        KeyBinding::new("cmd-shift-up", editor::SelectDocStart, e),
        KeyBinding::new("cmd-shift-down", editor::SelectDocEnd, e),
        KeyBinding::new("alt-left", editor::WordLeft, e),
        KeyBinding::new("alt-right", editor::WordRight, e),
        KeyBinding::new("alt-shift-left", editor::SelectWordLeft, e),
        KeyBinding::new("alt-shift-right", editor::SelectWordRight, e),
        KeyBinding::new("alt-backspace", editor::DeleteWordLeft, e),
        KeyBinding::new("alt-delete", editor::DeleteWordRight, e),
        KeyBinding::new("cmd-backspace", editor::DeleteToLineStart, Some("Editor && !code")),
        KeyBinding::new("ctrl-a", editor::LineStart, e),
        KeyBinding::new("ctrl-e", editor::LineEnd, e),
        KeyBinding::new("ctrl-space", editor::Complete, code),
        KeyBinding::new("ctrl-j", editor::QuickDoc, code),
        KeyBinding::new("ctrl-m", editor::MatchingBrace, code),
        KeyBinding::new("ctrl-shift-j", editor::JoinLines, code),
        KeyBinding::new("ctrl-g", editor::SelectNextOccurrence, code),
        KeyBinding::new("cmd-ctrl-g", editor::SelectAllOccurrences, code),
        KeyBinding::new("ctrl-alt-shift-down", editor::NextChange, code),
        KeyBinding::new("ctrl-alt-shift-up", editor::PreviousChange, code),
        KeyBinding::new("ctrl-alt-o", OptimizeImports, code),
        KeyBinding::new("ctrl-r", RunSelected, None),
        KeyBinding::new("ctrl-d", DebugSelected, None),
        KeyBinding::new("ctrl-shift-r", RunHere, None),
        KeyBinding::new("ctrl-shift-d", DebugHere, None),
        KeyBinding::new("ctrl-alt-r", ChooseRun, None),
        KeyBinding::new("cmd-d", ShowDiff, Some("Commit")),
        KeyBinding::new("ctrl-v", Branches, code),
    ]);
    #[cfg(not(target_os = "macos"))]
    keys.extend([
        KeyBinding::new("ctrl-left", editor::WordLeft, e),
        KeyBinding::new("ctrl-right", editor::WordRight, e),
        KeyBinding::new("ctrl-shift-left", editor::SelectWordLeft, e),
        KeyBinding::new("ctrl-shift-right", editor::SelectWordRight, e),
        KeyBinding::new("ctrl-home", editor::DocStart, e),
        KeyBinding::new("ctrl-end", editor::DocEnd, e),
        KeyBinding::new("ctrl-space", editor::Complete, code),
        KeyBinding::new("ctrl-shift-m", editor::MatchingBrace, code),
        KeyBinding::new("ctrl-shift-f10", RunHere, None),
        KeyBinding::new("ctrl-shift-f9", DebugHere, None),
        KeyBinding::new("ctrl-shift-j", editor::JoinLines, code),
    ]);
    keys
}

pub fn menus(cx: &App) {
    let m = |name: &'static str, items: Vec<MenuItem>| Menu::new(name).items(items);
    let commands = |groups: &[&str]| -> Vec<MenuItem> {
        use phoenix_menu::command_item;
        groups
            .iter()
            .enumerate()
            .flat_map(|(i, group)| {
                let lead = (i > 0).then(MenuItem::separator);
                lead.into_iter().chain(self::commands().into_iter().filter(move |(g, _, _)| g == group).map(|(_, name, action)| command_item(name, action)))
            })
            .collect()
    };
    cx.set_menus([
        m("Phoenix", vec![
            MenuItem::action("About Phoenix", About),
            MenuItem::action("Check for Updates…", CheckUpdates),
            MenuItem::separator(),
            MenuItem::action("Settings…", Preferences),
            MenuItem::action("Language Packs…", LanguagePacks),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Quit Phoenix", Quit),
        ]),
        m("File", vec![
            MenuItem::action("Open Folder…", OpenFolder),
            MenuItem::action("Open File…", OpenFile),
            MenuItem::separator(),
            MenuItem::action("Save All", SaveAll),
            MenuItem::action("Close Tab", CloseTab),
            MenuItem::action("Reopen Closed Tab", ReopenTab),
        ]),
        m("Edit", vec![
            MenuItem::os_action("Undo", editor::Undo, OsAction::Undo),
            MenuItem::os_action("Redo", editor::Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", editor::Cut, OsAction::Cut),
            MenuItem::os_action("Copy", editor::Copy, OsAction::Copy),
            MenuItem::os_action("Paste", editor::Paste, OsAction::Paste),
            MenuItem::os_action("Select All", editor::SelectAll, OsAction::SelectAll),
            MenuItem::separator(),
        ]
        .into_iter()
        .chain(commands(&["Edit"]))
        .collect()),
        m("Navigate", commands(&["Navigate"])),
        m("Code", commands(&["Code"])),
        m("Run", commands(&["Run"])),
        m("Git", commands(&["Git"])),
        m("Database", commands(&["Database"])),
        m("Agent", commands(&["Agent"])),
        m("View", commands(&["View"])),
    ]);
}

mod phoenix_menu {
    use gpui::{Action, MenuItem};
    /// Menu items take concrete actions; this one carries a boxed action.
    pub fn command_item(name: &'static str, action: Box<dyn Action>) -> MenuItem {
        MenuItem::Action { name: name.into(), action, os_action: None, checked: false, disabled: false }
    }
}
