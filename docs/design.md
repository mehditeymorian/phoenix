# Design

Decisions, and what they rest on. Researched in December 2026.

## GPUI for the interface

It draws Zed, on Metal, and became a library of its own [on 9 December 2026](https://zed.dev/blog/gpui-own-repository) under Apache 2.0. Alternatives looked at: egui (fast to build with, but redraws everything and looks like itself), iced (no comparable text stack for an editor), Slint (licensing and text editing), a web view (the memory this project exists to avoid).

Cost: it is before 1.0 and its API moves. The commit is pinned in `crates/phoenix/Cargo.toml`.

The Metal shaders are compiled when the app starts (`runtime_shaders`). That avoids needing Xcode to build.

## The index

IntelliJ keeps [file-based and stub indexes](https://plugins.jetbrains.com/docs/intellij/indexing-and-psi-stubs.html), and most features wait in "dumb mode" until they are complete. Phoenix takes the idea and drops the waiting: shards are published one by one, and every query works on what exists.

- A shard holds up to 4,000 files or 8 MB of source: sorted paths, declarations, and trigram posting lists. It is written once and memory-mapped.
- A changed file goes into a new shard and its old entry is marked dead. Shards that are mostly dead, or many small ones, are merged.
- Text search intersects the posting lists of a pattern's trigrams, then runs the real regular expression on the few files left. This is the [approach of Google Code Search](https://swtch.com/~rsc/regexp/regexp4.html). [Sparse n-grams](https://cursor.com/blog/fast-regex-search) would make the index smaller and are a possible next step.

Declarations come from tree-sitter, so they are syntactic. Types, usages and rename come from the language server.

## Language servers on demand

gopls [keeps its own index on disk](https://go.dev/blog/gopls-scalability) since 0.12, so a second semantic index would be waste. What costs memory is having the server running at all. Therefore nothing starts one until something needs types.

## Threads, not async

Servers, debuggers and agents are child processes on pipes. One reader thread each is simple to follow and costs little.

## Agents

[ACP](https://agentclientprotocol.com) is developed by JetBrains and Zed and spoken by dozens of agents. Being a client means no lock-in and no AI code to maintain here. The index is offered over MCP through the same binary: `phoenix mcp` connects to the running app if it has the project open, and opens the index itself if not.

## Security

- A pack's grammar is native code and runs in the app. Packs are installed only on request.
- Server install commands come from packs, are shown in full, and run in a visible terminal.
- An agent can write only inside the project through Phoenix. What the agent's own process does is governed by the agent.
- The MCP socket is readable by the current user only.
