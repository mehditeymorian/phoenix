<img src="assets/icon.png" width="112" alt="">

# Phoenix

A fast native window into your projects, for people whose agents write most of the code.

![Phoenix editing Go](assets/screenshot.webp)

You work with an agent in the terminal, and now and then you want to look: what changed, does it hold together, where is that function, why did the run fail. Phoenix opens at once, holds all your projects as tabs of one window, and answers with the care of the JetBrains tools, without one app per language and without gigabytes of memory. There is no web view and no JVM: the interface is drawn on the GPU with [GPUI](https://github.com/zed-industries/gpui).

**Status: early.** It is usable on real projects, and it has rough edges. See [what is missing](#what-is-missing).

## Install

On a Mac with Apple silicon:

```sh
curl -fsSL https://raw.githubusercontent.com/mehditeymorian/phoenix/main/tools/install | bash
```

While this repository is private, use GitHub's own tool: `gh api repos/mehditeymorian/phoenix/contents/tools/install -H 'Accept: application/vnd.github.raw' | bash`.

The disk image under [Releases](https://github.com/mehditeymorian/phoenix/releases) works too, but Phoenix is not notarised by Apple, so macOS refuses it once when it comes from a browser: allow it under System Settings, Privacy & Security. Later versions install from inside the app and open without asking.

## What it does

- **Search Everywhere** (Shift twice): files, types, symbols and actions in one list.
- **Navigation**: declaration, implementation, usages, file structure, recent files and places, bookmarks, TODO comments, back and forward. Peek at a declaration without leaving, and see the block you are in at the top.
- **Projects as tabs**: all of them in one window, each with its own files, tools and layout. A tab you have not looked at yet costs nothing, and a dot says that something there waits for you. Git worktrees open the same way.
- **Syntax check**: for 36 languages, in every file that is open or was just changed on disk, without a language server. One command checks the whole project: Kubernetes, 27,598 files, in 25 seconds on 4 threads.
- **Nothing lost**: files save by themselves, and Local History keeps a week of versions of each, with or without Git.
- **Suggestions as you type**: words, keywords, members and project names at once, joined by the language server when it answers. The rest of a line appears in grey, learned from how your own code goes on. Tab takes it. No model, and nothing leaves your computer.
- **Editing**: parameter hints, quick documentation, multiple carets, syntax-aware selection, folding, rename, quick fixes, formatting on save.
- **Find in Files** with a live, editable preview. Unsaved text is searched too.
- **Run**: finds `main` functions, tests, npm scripts and make targets by itself.
- **Debug**: values beside the code, watches, changing a value, threads, run to the caret, joining a running process. Breakpoints can have a condition, count hits, or print a message and go on.
- **Profile**: a flame graph and the cost of each line beside it, for Go, Python and Node programs run the normal way. Opens pprof, `.cpuprofile`, folded stacks and macOS `sample` files, or a running service.
- **Languages**: install servers and debuggers from Settings, each version in its own folder, with updates and a way back. The command is shown first, and nothing is downloaded or checked until you ask. A project's `.venv` is found by itself.
- **Coverage**: which lines the tests ran, in the margin.
- **Git**: a three-pane merge editor in a tab, conflicts you can reopen, rebase, cherry-pick, stashes, a commit graph, comparing branches and files, and committing single changes of a file.
- **Databases**: PostgreSQL, MySQL and SQLite. Edit rows and see the SQL before it runs, consoles with completion that writes whole joins, and a searchable history.
- **Windows**: split editors any way, put tool windows in six places, save layouts, and open a second complete window.
- **Documents**: Markdown, CSV, SVG and pictures drawn natively, beside their source.
- **Plugins**: eighteen come with Phoenix, all free. For working with agents: Review Changes, Agent Sessions, Project Overview, GitHub, Endpoints, Dependencies, Secret Scan, Project Linters. And: HTTP client, Vim keys, Docker, environment files, Git line notes, rainbow brackets, JSON tools, text tools, ignore files, log colours. They are off until you add them. More can be [written in any language](docs/plugins.md).
- **Themes**: change every colour as you watch, or import a theme from VS Code or JetBrains.
- **Agents**: any program that speaks the [Agent Client Protocol](https://agentclientprotocol.com), such as Claude, Codex, Gemini CLI, Copilot or OpenCode.
- **From the terminal**: `phoenix check` looks for syntax errors and leaves with 1 when there are any, for scripts and hooks.
- **Quick look**: `phoenix file.go:42` opens a file at once, with no project and no index.

Shortcuts follow the IntelliJ macOS keymap, or VS Code's. Every one can be changed in Settings.

## How it stays light

| | |
|---|---|
| **Languages are packs** | The app knows no language. A pack is a manifest, a small compiled grammar and a few queries. Its grammar loads when you open such a file. |
| **The index is on disk** | Names, structure and a trigram index of all text live in memory-mapped files. The system can drop those pages whenever it needs the memory. |
| **Work is not repeated** | Reopening a project compares sizes and times and indexes only what changed. Adding a language reads only that language's files: on Kubernetes, adding Python takes 0.6 s. Indexing says why it runs, can be paused, and uses at most four threads. |
| **Language servers wait** | Reading, searching and jumping use the index. A server such as gopls starts at the first edit, completion or usage search, and stops after ten idle minutes. |
| **It is in the status bar** | Memory of Phoenix, each language server, the debugger and the agent, measured, always visible. |

Measured on the Kubernetes repository (32,128 files, 5.7 million lines of Go) on a 4-core Linux machine with software rendering, on 28 December 2026. macOS has not been measured yet.

| | |
|---|---|
| First index | 28 s, 135 MB at its peak |
| Opening it again | window drawn in 0.7 s, changes checked in 0.6 s |
| Memory, project open | 44 MB private, plus index pages the system can drop |
| Find a symbol among 898,000 | 2 to 9 ms |
| Find text in every file | 42 ms, shown |
| Index on disk | 81 MB |

## AI native, not an AI harness

Phoenix contains no model, prompts or keys. It gives the agent you already use what an IDE knows: the project index, exact usages, current problems, a syntax check after each edit, unsaved text and what you are looking at. These are MCP tools, so they also work outside the app:

```sh
claude mcp add phoenix -- phoenix mcp /path/to/project
```

Your agent also writes commit messages, changes or explains selected lines, and takes over a failed run. Those small requests go to a session that may not run commands or touch files: only its text comes back.

Edits go through open editors, so they can be undone. Agents that offer an ask-first mode are started in it. A snapshot is taken before the first prompt, and *Undo all* returns to it.

## Build

On an Apple silicon Mac with [Rust](https://rustup.rs):

```sh
tools/build-packs target/release/packs   # language packs, needs Python 3 and the Xcode command line tools
cargo run --release -p phoenix
tools/bundle-macos                       # dist/Phoenix.app
```

`tools/bundle-macos` also works on Linux with LLVM's linker, Zig and `rcodesign`; nothing from Apple's SDK is needed. The app itself runs on Linux too, which is how it is tested.

## Releases

GitHub Actions tests every push on Linux, and opens the app there to use nearly every command once ([`tools/smoke`](tools/smoke)). For a release, change `version` in `Cargo.toml`, commit it with `Cargo.lock`, then push a tag with the same number:

```sh
git tag v0.5.0 && git push origin v0.5.0
```

A Mac then builds the app and its disk image, installs Phoenix from that image and opens it. Only if its window stays up, and the tests pass, is the release published. The steps are in [`tools/ci`](tools/ci); [`tools/dmg`](tools/dmg) makes the image.

## Language packs

Settings, Languages, or `phoenix packs add go`. To make one, copy a folder from [`packs/`](packs):

```
pack.toml        name, extensions, comments, server, debugger and where to get them, run commands
grammar.dylib    a compiled tree-sitter grammar
highlights.scm   colours
symbols.scm      what Search Everywhere and Structure list
runnables.scm    what gets a run arrow
```

`syntax` in `pack.toml` says how far the grammar can be trusted to find mistakes (`full`, `brackets` or `off`), and `confirm` names the language's own parser, such as `gofmt -e`, which then has the last word.

A server or debugger can name its `package`: `go:golang.org/x/tools/gopls`, `npm:pyright` or `pip:debugpy`. Phoenix then installs and updates it. For anything else, `install` holds a command.

Then `phoenix packs add ./my-pack`. Packs that come with the app are updated with it, unless you edited them. A grammar is native code: install packs only from people you trust.

## Layout

- `crates/phoenix-core`: the engine, with no interface. Packs, index, LSP, DAP, git, ACP and MCP clients.
- `crates/phoenix`: the app.
- `packs`: 36 languages.
- [`docs/design.md`](docs/design.md): decisions and the research behind them.

## What is missing

- Remote development and collaboration.
- Coverage for languages other than Go.
- Bidirectional text in the editor, and screen reader support.
- Refactorings are those the language server offers. JetBrains has more.

## License

Apache 2.0. Fonts: Inter and JetBrains Mono, both under the SIL Open Font License. Each language pack carries its grammar's license.
