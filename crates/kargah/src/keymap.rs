//! Commands, their shortcuts and the menu bar. Shortcuts follow the IntelliJ macOS keymap.
use crate::{agent, editor, picker, terminal};
use gpui::*;

actions!(
    kargah,
    [
        About, Quit, CloseWindow, OpenFolder, OpenFile, Preferences, SearchEverywhere, GoToType, GoToFile, GoToSymbol, FindAction, RecentFiles,
        FindInFiles, FileStructure, GoToDeclaration, GoToImplementation, GoToTypeDeclaration, FindUsages, Rename, ShowActions, ReformatCode,
        OptimizeImports, RunSelected, DebugSelected, RunHere, DebugHere, ChooseRun, StopRun, Save, SaveAll, CloseTab, ReopenTab, NextEditorTab,
        PreviousEditorTab, GoBack, GoForward, GoToLine, FindInFile, ReplaceInFile, FindNext, FindPrevious, CommitChanges, Push, Pull, Branches,
        ShowDiff, Annotate, FileHistory, ProjectTool, CommitTool, StructureTool, FindTool, RunTool, DebugTool, ProblemsTool, GitTool, TerminalTool,
        AgentTool, ToggleBreakpoint, Resume, StepOver, StepInto, StepOut, SplitRight, ToggleTheme, AskAgent, HideTools, LanguagePacks, Engines,
        BiggerText, SmallerText, NewTerminal, SelectInProject
    ]
);

/// Everything Find Action lists: (where it belongs, name, action).
pub fn commands() -> Vec<(&'static str, &'static str, Box<dyn Action>)> {
    macro_rules! list {
        ($($group:literal, $name:literal, $action:expr;)*) => { vec![$(($group, $name, Box::new($action) as Box<dyn Action>)),*] };
    }
    list![
        "Navigate", "Search Everywhere", SearchEverywhere;
        "Navigate", "Go to Type", GoToType;
        "Navigate", "Go to File", GoToFile;
        "Navigate", "Go to Symbol", GoToSymbol;
        "Navigate", "Find Action", FindAction;
        "Navigate", "Recent Files", RecentFiles;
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
        "Edit", "Move Line Up", editor::MoveLineUp;
        "Edit", "Move Line Down", editor::MoveLineDown;
        "Edit", "Comment with Line Comment", editor::ToggleComment;
        "Edit", "Toggle Case", editor::ToggleCase;
        "Edit", "Fold or Unfold", editor::ToggleFold;
        "Edit", "Fold All", editor::FoldAll;
        "Edit", "Unfold All", editor::UnfoldAll;
        "Code", "Show Context Actions", ShowActions;
        "Code", "Reformat Code", ReformatCode;
        "Code", "Optimize Imports", OptimizeImports;
        "Code", "Rename", Rename;
        "Code", "Complete Code", editor::Complete;
        "Code", "Quick Documentation", editor::QuickDoc;
        "Code", "Parameter Info", editor::ParameterInfo;
        "Run", "Run", RunSelected;
        "Run", "Debug", DebugSelected;
        "Run", "Run What Is Under the Caret", RunHere;
        "Run", "Debug What Is Under the Caret", DebugHere;
        "Run", "Choose What to Run", ChooseRun;
        "Run", "Stop", StopRun;
        "Run", "Toggle Breakpoint", ToggleBreakpoint;
        "Run", "Resume", Resume;
        "Run", "Step Over", StepOver;
        "Run", "Step Into", StepInto;
        "Run", "Step Out", StepOut;
        "Git", "Commit", CommitChanges;
        "Git", "Push", Push;
        "Git", "Update Project", Pull;
        "Git", "Branches", Branches;
        "Git", "Show Diff", ShowDiff;
        "Git", "Annotate with Git Blame", Annotate;
        "Git", "Show File History", FileHistory;
        "Agent", "Ask Agent About Selection", AskAgent;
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
        "View", "Hide All Tool Windows", HideTools;
        "View", "Split Right", SplitRight;
        "View", "Switch Between Light and Dark", ToggleTheme;
        "View", "Increase Font Size", BiggerText;
        "View", "Decrease Font Size", SmallerText;
        "View", "What Is Using Memory", Engines;
        "File", "Open Folder", OpenFolder;
        "File", "Open File", OpenFile;
        "File", "Save", Save;
        "File", "Save All", SaveAll;
        "File", "Close Tab", CloseTab;
        "File", "Reopen Closed Tab", ReopenTab;
        "File", "Language Packs", LanguagePacks;
        "File", "Settings", Preferences;
    ]
}

pub fn bind(cx: &mut App) {
    let e = Some("Editor");
    let code = Some("Editor && code");
    let k = KeyBinding::new;
    let mut keys = vec![
        k("left", editor::Left, e),
        k("right", editor::Right, e),
        k("up", editor::Up, None),
        k("down", editor::Down, None),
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
        KeyBinding::new("secondary-a", editor::SelectAll, e),
        KeyBinding::new("backspace", editor::Backspace, e),
        KeyBinding::new("shift-backspace", editor::Backspace, e),
        KeyBinding::new("delete", editor::Delete, e),
        KeyBinding::new("enter", editor::Newline, e),
        KeyBinding::new("shift-enter", editor::NewlineBelow, code),
        KeyBinding::new("secondary-alt-enter", editor::NewlineAbove, code),
        KeyBinding::new("tab", editor::Tab, e),
        KeyBinding::new("shift-tab", editor::Outdent, e),
        KeyBinding::new("escape", editor::Escape, None),
        KeyBinding::new("secondary-z", editor::Undo, e),
        KeyBinding::new("secondary-shift-z", editor::Redo, e),
        KeyBinding::new("secondary-c", editor::Copy, e),
        KeyBinding::new("secondary-x", editor::Cut, e),
        KeyBinding::new("secondary-v", editor::Paste, e),
        KeyBinding::new("secondary-d", editor::Duplicate, code),
        KeyBinding::new("secondary-backspace", editor::DeleteLine, code),
        KeyBinding::new("secondary-/", editor::ToggleComment, code),
        KeyBinding::new("secondary-shift-u", editor::ToggleCase, code),
        KeyBinding::new("alt-up", editor::ExtendSelection, code),
        KeyBinding::new("alt-down", editor::ShrinkSelection, code),
        KeyBinding::new("alt-shift-up", editor::MoveLineUp, code),
        KeyBinding::new("alt-shift-down", editor::MoveLineDown, code),
        KeyBinding::new("secondary-alt-up", editor::AddCaretAbove, code),
        KeyBinding::new("secondary-alt-down", editor::AddCaretBelow, code),
        KeyBinding::new("secondary-p", editor::ParameterInfo, code),
        KeyBinding::new("f1", editor::QuickDoc, code),
        KeyBinding::new("f2", editor::NextProblem, code),
        KeyBinding::new("shift-f2", editor::PreviousProblem, code),
        KeyBinding::new("secondary-.", editor::ToggleFold, code),
        KeyBinding::new("secondary-shift--", editor::FoldAll, code),
        KeyBinding::new("secondary-shift-=", editor::UnfoldAll, code),
        KeyBinding::new("alt-j", editor::SelectNextOccurrence, code),
        // Popups
        KeyBinding::new("tab", picker::NextTab, Some("Picker > Editor")),
        KeyBinding::new("shift-tab", picker::PreviousTab, Some("Picker > Editor")),
        // Agent
        KeyBinding::new("enter", agent::Send, Some("Composer > Editor")),
        KeyBinding::new("shift-enter", agent::NewLine, Some("Composer > Editor")),
        // Terminal
        KeyBinding::new(if cfg!(target_os = "macos") { "cmd-c" } else { "ctrl-shift-c" }, terminal::CopyOutput, Some("Terminal")),
        KeyBinding::new(if cfg!(target_os = "macos") { "cmd-v" } else { "ctrl-shift-v" }, terminal::PasteInput, Some("Terminal")),
        // Workspace
        KeyBinding::new("secondary-q", Quit, None),
        KeyBinding::new("secondary-,", Preferences, None),
        KeyBinding::new("secondary-shift-o", GoToFile, None),
        KeyBinding::new("secondary-o", GoToType, None),
        KeyBinding::new("secondary-alt-o", GoToSymbol, None),
        KeyBinding::new("secondary-shift-a", FindAction, None),
        KeyBinding::new("secondary-e", RecentFiles, None),
        KeyBinding::new("secondary-shift-f", FindInFiles, None),
        KeyBinding::new("secondary-f12", FileStructure, None),
        KeyBinding::new("secondary-b", GoToDeclaration, code),
        KeyBinding::new("secondary-alt-b", GoToImplementation, code),
        KeyBinding::new("secondary-shift-b", GoToTypeDeclaration, code),
        KeyBinding::new("alt-f7", FindUsages, code),
        KeyBinding::new("shift-f6", Rename, code),
        KeyBinding::new("alt-enter", ShowActions, code),
        KeyBinding::new("secondary-alt-l", ReformatCode, code),
        KeyBinding::new("secondary-s", SaveAll, None),
        KeyBinding::new("secondary-w", CloseTab, None),
        KeyBinding::new("secondary-shift-t", ReopenTab, None),
        KeyBinding::new("secondary-shift-]", NextEditorTab, None),
        KeyBinding::new("secondary-shift-[", PreviousEditorTab, None),
        KeyBinding::new("secondary-[", GoBack, None),
        KeyBinding::new("secondary-]", GoForward, None),
        KeyBinding::new("secondary-l", GoToLine, code),
        KeyBinding::new("secondary-f", FindInFile, None),
        KeyBinding::new("secondary-r", ReplaceInFile, code),
        KeyBinding::new("secondary-g", FindNext, None),
        KeyBinding::new("secondary-shift-g", FindPrevious, None),
        KeyBinding::new("f3", FindNext, None),
        KeyBinding::new("shift-f3", FindPrevious, None),
        KeyBinding::new("secondary-k", CommitChanges, None),
        KeyBinding::new("secondary-shift-k", Push, None),
        KeyBinding::new("secondary-t", Pull, None),
        KeyBinding::new("secondary-1", ProjectTool, None),
        KeyBinding::new("secondary-0", CommitTool, None),
        KeyBinding::new("secondary-7", StructureTool, None),
        KeyBinding::new("secondary-3", FindTool, None),
        KeyBinding::new("secondary-4", RunTool, None),
        KeyBinding::new("secondary-5", DebugTool, None),
        KeyBinding::new("secondary-6", ProblemsTool, None),
        KeyBinding::new("secondary-9", GitTool, None),
        KeyBinding::new("alt-f12", TerminalTool, None),
        KeyBinding::new("secondary-i", AgentTool, None),
        KeyBinding::new("secondary-shift-i", AskAgent, None),
        KeyBinding::new("secondary-f8", ToggleBreakpoint, code),
        KeyBinding::new("secondary-alt-r", Resume, None),
        KeyBinding::new("f9", Resume, None),
        KeyBinding::new("f8", StepOver, None),
        KeyBinding::new("f7", StepInto, None),
        KeyBinding::new("shift-f8", StepOut, None),
        KeyBinding::new("shift-f10", RunSelected, None),
        KeyBinding::new("shift-f9", DebugSelected, None),
        KeyBinding::new("secondary-f2", StopRun, None),
        KeyBinding::new("secondary-shift-f12", HideTools, None),
        KeyBinding::new("secondary-=", BiggerText, None),
        KeyBinding::new("secondary--", SmallerText, None),
    ];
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
    cx.bind_keys(keys);
}

pub fn menus(cx: &App) {
    let m = |name: &'static str, items: Vec<MenuItem>| Menu::new(name).items(items);
    let commands = |groups: &[&str]| -> Vec<MenuItem> {
        use kargah_menu::command_item;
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
        m("Kargah", vec![
            MenuItem::action("About Kargah", About),
            MenuItem::separator(),
            MenuItem::action("Settings…", Preferences),
            MenuItem::action("Language Packs…", LanguagePacks),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Quit Kargah", Quit),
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
        m("Agent", commands(&["Agent"])),
        m("View", commands(&["View"])),
    ]);
}

mod kargah_menu {
    use gpui::{Action, MenuItem};
    /// Menu items take concrete actions; this one carries a boxed action.
    pub fn command_item(name: &'static str, action: Box<dyn Action>) -> MenuItem {
        MenuItem::Action { name: name.into(), action, os_action: None, checked: false, disabled: false }
    }
}
