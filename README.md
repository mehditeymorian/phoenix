<p align="center"><img src="assets/icon.png" width="104" alt=""></p>
<h1 align="center">Phoenix</h1>
<p align="center">A fast, native window into your projects, for when agents write most of the code.</p>
<p align="center">
  <a href="https://github.com/mehditeymorian/phoenix/releases/latest">Download</a> ·
  <a href="#what-it-is-for">Use cases</a> ·
  <a href="#features">Features</a> ·
  <a href="docs/plugins.md">Plugins</a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

![An agent changes three files. Phoenix lists them, compares them, and points at the one that broke](docs/media/review.gif)

Your agent works in a terminal. Now and then you want to look: what changed, does it hold together, where is that function, why did the run fail. Phoenix opens at once, keeps all your projects as tabs of one window, and lets you fix a line by hand when that is quicker than asking.

It is written in Rust and drawn on the GPU with [GPUI](https://github.com/zed-industries/gpui). There is no web view, no account, no telemetry and no AI model inside.

> **Early days.** Phoenix is for Macs with Apple silicon. It works on real projects, and it has rough edges: see [what is missing](#what-is-missing).

## Install

With Homebrew:

```sh
brew tap mehditeymorian/phoenix https://github.com/mehditeymorian/phoenix
brew install --cask mehditeymorian/phoenix/phoenix-ide
```

Or with a script:

```sh
curl -fsSL https://raw.githubusercontent.com/mehditeymorian/phoenix/main/tools/install | bash
```

Or take the disk image from [Releases](https://github.com/mehditeymorian/phoenix/releases). Phoenix is [not notarised by Apple yet](docs/signing.md), so a copy from the browser is refused once: allow it under System Settings, Privacy & Security. The first two compare the download with its checksum and leave no mark on it that makes macOS refuse it.

When a new version is out, a window shows what changed and installs it if you say so. *Check for Updates…* in the Phoenix menu looks at once.

The script also links `phoenix` into Homebrew's folder, `/usr/local/bin` or `~/.local/bin`, whichever it may write to, for scripts and agents. Otherwise the program is `/Applications/Phoenix.app/Contents/MacOS/phoenix`.

## What it is for

**Reading what an agent did.** *Review Changes* compares the project with the last time you looked, not with the last commit, so work that is already committed does not slip past. Files in most languages are checked for syntax errors the moment they are written, open or not. *Agent Sessions* shows what was asked and answered in Claude Code, Codex and Gemini CLI.

**Working on several things at once.** Every project is a tab with its own files, tools and layout, and so is every Git worktree. A dot on a tab says that a run ended there or an agent needs an answer.

**Finding your way in a large codebase.** Tap Shift twice for files, types, symbols and commands. Kubernetes, 28,000 files, takes 15 seconds to index once. After that its window is there in a quarter of a second.

**Giving an agent better eyes.** `phoenix mcp` offers the index, exact usages, problems and a syntax check to any agent that speaks MCP.

**A check in a script or hook.** `phoenix check` looks for syntax errors in most of its 36 languages without building anything, and leaves with 1 when it finds one. `phoenix resolve` settles the conflicts of a merge or rebase that have only one answer, says why, and leaves with 1 while others remain.

## Features

### Find anything

![Tapping Shift twice, jumping to a function, then searching text with a live preview](docs/media/find.gif)

Names match by their initials or any part. Text search has a live preview, and includes what you have not saved.

### Merging that explains itself

![Two of four files settle at once. In a third, each conflict comes with a suggestion and the reason for it](docs/media/settle.gif)

Most conflicts are not disagreements: two imports, two functions at the end of a file, two entries in `package.json`. Phoenix recognises them, says why both can stay, and parses the file again before it offers anything. Files with only one possible answer settle with one click, and every other conflict is left to you, or to your agent, whose answers are shown and never used by themselves. A conflict you resolved once is resolved the same way next time.

- **Before a merge** the branch menu says how many files would conflict, without touching any.
- **After any Git command** there is Undo: merges, rebases, commits, deleted branches and stashes, even discarded changes.
- **Edit History** rewords, joins, reorders and drops commits in one list, and changes can go straight into an older commit.
- **Pushing** changed commits asks first, lists what would leave the server, and does nothing if someone else pushed.
- **The log** finds `code:text`, `author:`, `branch:`, `file:` and `since:2w`, and the history of just the lines you selected.

### Suggestions without a model

![Typing a Go method. The list comes from the language server, the grey text from the project itself](docs/media/suggest.gif)

Words, keywords and project names appear at once, and the language server joins when it answers. The grey rest of a line comes from how such lines go on elsewhere in your own code. Tab takes it, and nothing leaves your computer.

### Everything by keyboard

![Holding the key shows a number on every tool](docs/media/numbers.gif)

Hold <kbd>⌘</kbd> and every tool on the left shows its number. Add <kbd>⌥</kbd> for the title bar, or <kbd>⌃</kbd> for the right side. Elsewhere it is <kbd>Ctrl</kbd>, with <kbd>Alt</kbd> and <kbd>Shift</kbd>. All other shortcuts can be changed, and there is a VS Code set to start from.

Every window has the same two buttons. **Minimize** (<kbd>⇧</kbd> <kbd>Esc</kbd>) puts it away as it is: a tool waits behind its icon with its programs still running, and a search or the settings wait at the bottom of the window. **Close** also ends what is inside, and asks first when that would stop something.

### And when you need more

| | |
|---|---|
| ![Stopped at a breakpoint, with values beside the code](docs/media/debugger.webp) | ![Three panes with two conflicts left](docs/media/merge.webp) |
| **Debugger.** Values beside the code, conditions, watches, joining a running process. | **Git.** Three panes that scroll together, a commit graph, stashes, worktrees, committing single changes. |
| ![A filtered table](docs/media/database.webp) | ![The memory window over a light theme](docs/media/memory.webp) |
| **Databases.** PostgreSQL, MySQL and SQLite. See the SQL before an edit runs. | **Memory, in the open.** One click shows what each process uses, and stops it. |

- **Languages**: 36, each a small pack that loads when you open such a file. Servers and debuggers install from Settings, after the command is shown.
- **Run, profile, coverage**: `main` functions, tests, npm scripts and make targets are found by themselves. Flame graphs for Go, Python and Node, with the cost of each line beside it.
- **Editing**: multiple carets, folding, rename, quick fixes, formatting on save, and Local History with a week of versions.
- **Documents**: Markdown, CSV, SVG and pictures, drawn natively beside their source.
- **Agents inside**: any program that speaks the [Agent Client Protocol](https://agentclientprotocol.com). Changes go through open editors, so they can be undone.
- **Themes**: change every colour as you watch, or import a theme made for VS Code or a JetBrains colour scheme.

### Plugins

Eighteen come with the app. They are off until you add them, and nothing is downloaded.

| For working with agents | For everyday work |
|---|---|
| Review Changes, Agent Sessions, Project Overview, GitHub, Endpoints, Dependencies, Secret Scan, Project Linters | HTTP Client, Vim Keys, Docker, Environment Files, Git Line Notes, Bracket Colours, JSON Tools, Text Tools, Ignore Files, Log Colours |

A plugin is a separate program in any language that reads and writes JSON lines. If it hangs, Phoenix does not. [How to write one](docs/plugins.md).

## How it stays light

| | |
|---|---|
| **Languages are packs** | The app knows no language. A pack is a manifest, a compiled grammar and a few queries. |
| **The index is on disk** | Names, structure and text live in memory-mapped files that the system can drop when it needs the memory. |
| **Work is not repeated** | Reopening a project reads only what changed. Indexing says why it runs, can be paused, and uses four threads at most. |
| **Servers wait** | Reading and searching use the index. A language server starts at the first edit and stops after ten quiet minutes. |

Measured with [`tools/bench`](tools/bench) on Kubernetes 1.35 (28,347 files), on GitHub's Mac for builds: a virtual M2 Pro with 5 cores and 14 GB, macOS 26, Phoenix 0.10.2, December 2026.

| First index | Window on screen, afterwards | Memory with the project open | A symbol among 710,000 | Text in every file |
|---|---|---|---|---|
| 14.8 s | 0.23 s | 45 MB | 1 to 4 ms | 5 to 20 ms |

The very first search after a start reads the index from disk and takes longer: 87 ms for a symbol and 0.44 s for text. Language servers and agents use memory of their own.

## With your agent

```sh
claude mcp add phoenix -- phoenix mcp /path/to/project
```

The tools are `find_symbol`, `outline`, `read_symbol`, `search_text`, `find_files`, `find_usages`, `problems`, `check_syntax` and `editor_focus`. They work with or without the app open; exact usages, problems and focus need it. If your terminal does not know `phoenix`, use the full path from [Install](#install).

## Build

With [Rust](https://rustup.rs), Python 3 and the Xcode command line tools:

```sh
tools/build-packs target/release/packs   # language packs
cargo run --release -p phoenix
tools/bundle-macos                       # dist/Phoenix.app
```

It also runs on Linux, which is where it is tested and where these pictures were made. [CONTRIBUTING.md](CONTRIBUTING.md) has the layout of the source, tests and releases, and [docs/design.md](docs/design.md) the decisions behind it.

## What is missing

- [Notarisation](docs/signing.md), and a build for Intel Macs, Windows or packaged Linux.
- Remote development and collaboration.
- Coverage for languages other than Go.
- Right-to-left text in the editor, and screen reader support.
- Refactorings beyond those the language server offers.

## Licence and names

Phoenix is under the [Apache License 2.0](LICENSE). It is built on the work of others: see [NOTICE](NOTICE), and Open Source Licences in the app for every text.

Phoenix is an independent project, not affiliated with or endorsed by any company named here. JetBrains, VS Code, Docker, GitHub, Claude, Codex, Gemini and other names belong to their owners and are used only to say what Phoenix works with.
