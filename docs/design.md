# Design

Phoenix is not meant to be the place where code is written all day. Agents do much of that now. It is the place to look: quickly, at any of several projects, with enough depth to judge what was done and to fix a line by hand.

Decisions, and what they rest on. Researched in December 2026.

## GPUI for the interface

It draws Zed, on Metal, and became a library of its own [on 9 December 2026](https://zed.dev/blog/gpui-own-repository) under Apache 2.0. Alternatives looked at: egui (fast to build with, but redraws everything and looks like itself), iced (no comparable text stack for an editor), Slint (licensing and text editing), a web view (the memory this project exists to avoid).

Cost: it is before 1.0 and its API moves. The commit is pinned in `crates/phoenix/Cargo.toml`.

The Metal shaders are compiled when the app starts (`runtime_shaders`). That avoids needing Xcode to build.

## The index

Many tools make you wait until their index is complete. Here shards are published one by one, and every query works on what exists.

- A shard holds up to 4,000 files or 8 MB of source: sorted paths, declarations, and trigram posting lists. It is written once and memory-mapped.
- A changed file goes into a new shard and its old entry is marked dead. Shards that are mostly dead, or many small ones, are merged.
- Text search intersects the posting lists of a pattern's trigrams, then runs the real regular expression on the few files left. This is the [approach of Google Code Search](https://swtch.com/~rsc/regexp/regexp4.html). [Sparse n-grams](https://cursor.com/blog/fast-regex-search) would make the index smaller and are a possible next step.

Declarations come from tree-sitter, so they are syntactic. Types, usages and rename come from the language server.

An index is only useful if people trust it, and they stop trusting one that works for no visible reason. So every run has a reason in plain words ("Go was added", "340 files changed at once, mostly in vendor/"), and the last forty are kept. The state on disk records which version of each language the symbols were made with. When one changes, its files are marked as outdated and nothing else is read. Pieces of the index that are mostly outdated are rewritten from their own contents, not from the source files.

Pausing ends the run instead of holding it. Finished work is already saved, so continuing is an ordinary refresh that finds less to do. The same path makes closing the app during a first index harmless.

## Language servers on demand

gopls [keeps its own index on disk](https://go.dev/blog/gopls-scalability) since 0.12, so a second semantic index would be waste. What costs memory is having the server running at all. Therefore nothing starts one until something needs types.

## Syntax without a server

Every pack brings a grammar, and a grammar knows where it failed. Taken at its word it is wrong too often: grammars trail their languages, and C or templates cannot be parsed before something expands them. Measured on Kubernetes and fifteen other repositories, the plain approach reported 349 good files of Kubernetes. So:

- JSON, YAML, TOML, XML and go.mod are checked by exact parsers.
- For the rest the tree only suspects. If the language has a parser of its own (`gofmt -e`, `bash -n`), it is asked, and has the last word.
- Grammars that cannot be trusted say nothing, or speak only of brackets that do not pair.
- A line is reported once, and not at all while a language server that knows more is running.

After that, 5 files of 27,598 were left, and 4 of them are broken on purpose or by mistake.

## The rest of a line

Code repeats itself. The grey text is the longest beginning of the current line that was written before, here or in the sixty nearest files of the same kind, followed for as long as three fifths of its past continuations agree. That is a search over at most two megabytes, so it takes no model and no index of its own, and it stays silent when the evidence is thin.

## Conflicts with one answer

Git compares lines, so it reports a conflict whenever two people touched the same place. `resolve.rs` looks at what the lines are. Each rule knows one case and gives its reason: imports, whole declarations with different names, entries of a data file, lines that were only moved sideways, lists where order means nothing. An answer is *sure* when neither the order nor the choice is a guess, and only sure answers are used without being looked at. The rest are suggestions.

Before anything is offered, the whole file is parsed with it. What breaks the file or declares a name twice is dropped. The second check also runs when a file is finished, because git sees no conflict when both sides add the same function in different places.

`cargo run --release -p phoenix-core --example replay -- REPOSITORY` merges every merge commit of a repository again and compares the answers with what was committed. In December 2026, over seven projects (caddy, consul-template, flask, Home Assistant's frontend, k6, logstash, prometheus) with 2,763 conflicts:

| | Answered | As committed | Same lines, other place | Different |
|---|---|---|---|---|
| Sure, without go.sum | 273 | 219 | 20 | 34 |
| Likely | 725 | 526 | 48 | 151 |

Most of the different ones among the sure were read. Nearly all were tidied by hand in the same commit, such as an import that had become unused. Three kinds were real mistakes and are fixed: one name imported from two places, a lost indentation, and a function and a method of the same name. go.sum differs often because `go mod tidy` removes lines afterwards.

An agent is asked only on request, about the conflicts that are left, with the commits of both sides. Its answers appear as suggestions.

## Undo for Git

Before a command that moves a branch or throws work away, `undo.rs` notes every local branch, and keeps uncommitted work, untracked files or a stash as objects in the repository. Undo moves the branches back only if they are still where the command left them. It never touches the server.

## Several projects in a window

A window holds rooms, and each is a complete workspace. Only the one in front is drawn. The others keep their index, terminals and agents, but may not take the keyboard or open anything: they raise a dot. A project restored from last time is only a name until it is clicked.

Minimizing and closing are the same for every tool window and popup and live in `workspace/windows.rs`. A minimized popup is kept whole, with its fields, results and subscriptions, and comes back by the same shortcut. Closing drops it. A tool that holds something, such as a terminal or a conversation, shows a line under its icon while it is minimized.

## Work in the background

Everything that takes a while shows in one place, a small bar on the right of the status bar: what was asked for first, then what Phoenix does on its own (the agent, updates, indexing, language servers). Work holds a `Progress` for as long as it runs, so the bar cannot outlive it. Git tells how far it is with `--progress`; where it does not, such as a fetch from several remotes, the bar moves without claiming a share. What ends within a quarter of a second never shows.

## Updates

`updates.rs` holds the state of an update for the whole app and the one window that shows it. Phoenix asks GitHub once a day. What it finds opens the window behind the keyboard: it is in front, but typing goes on where it was, so a Return meant for the code cannot start an update. *Later* asks again a day after, *Skip This Version* waits for the next one, and Check for Updates offers it all the same.

A download has to match GitHub's checksum, have a whole signature, be signed by the same developer once this copy is signed by one, and say the right version. It then takes the place of the app in one step, and the old one goes back if that fails. The running copy stays as it is until the restart.

A new task calls `Project::begin` and keeps what it gives until it is done. Git commands that go through `git_run`, `git_do` or `git_risk` do so already.

## Installing servers and debuggers

Go, npm and pip already solve downloading, checksums and versions, so Phoenix runs them instead of replacing them. Each version goes to a folder of its own under one tools folder, and a link says which is in use. The user's own programs are never changed, and are used when there is none here.

- The exact command is shown before it runs, and it runs in the Run window where its output can be read.
- npm packages are installed with `--ignore-scripts`. Install scripts are the usual way in for an attack, and none of these packages need them.
- Names and versions from packs and registries must be plain words before they reach a shell.
- The version that was replaced stays until the next update.

## Threads, not async

Servers, debuggers and agents are child processes on pipes. One reader thread each is simple to follow and costs little.

## Agents

[ACP](https://agentclientprotocol.com) is developed by JetBrains and Zed and spoken by dozens of agents. Being a client means no lock-in and no AI code to maintain here. The index is offered over MCP through the same binary: `phoenix mcp` connects to the running app if it has the project open, and opens the index itself if not.

## Security

- A pack's grammar is native code and runs in the app. Packs are installed only on request.
- Server install commands come from packs, are shown in full, and run in a visible terminal.
- An agent can write only inside the project through Phoenix. What the agent's own process does is governed by the agent.
- The MCP socket is readable by the current user only.
