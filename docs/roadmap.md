# Roadmap

What Phoenix cares about, and what is next.

| Area | The idea | Since |
|---|---|---|
| Merging | A tab, not a dialog. Resolved files stay in the list, each with Undo. Unfinished work survives a restart, and sides carry the names of their branches, also in a rebase | 0.2 |
| Tools | Six places to put them, named layouts, and second windows that are complete | 0.2 |
| Databases | Schemas are read on a connection of their own, so they never hold up a query. The server itself enforces read-only | 0.2 |
| Plugins | Separate programs that speak a [small versioned protocol](plugins.md), so a bad one cannot slow or break the app | 0.3 |
| Debugging | Values load after the stop is shown. Any run can be profiled. A slow condition says that it is the slow part | 0.3 |
| Indexing | Says what changed and why it runs, uses four threads at most, and can be paused. A new language reads only its own files | 0.4 |
| Languages | The nearest `.venv` is used. Servers and debuggers are installed when you say so, after showing the command, and the version before stays | 0.4 |
| Saving | By itself, with a week of versions that survive updates, and never reformatting while you type | 0.5 |
| Working with agents | Review compares with the last time you looked. Projects and worktrees are tabs of one window | 0.7 |
| Keyboard | Numbers on every tool while a key is held | 0.8 |
| Git | Conflicts with one answer settle themselves and say why. Every command can be undone. What would conflict is known before merging | 0.10 |
| Updates | One window for all of it. It opens by itself but leaves the keyboard alone, and nothing is downloaded until you say so | 0.12 |

## Later

- Splitting one large change into several commits with the agent's help, stacked branches, finding the commit that broke something (bisect), signing, submodules and LFS.
- Soft wrap, structural search, call hierarchy, file watchers, run configurations you edit by hand.
- Notarisation. The release builds for it; what is missing is the [certificate](signing.md).
- Coverage for Python and JavaScript, and a debugger for Node.
- TypeScript 7 brings its own language server. It should replace `typescript-language-server`, which only works with version 6.
- Installing `rust-analyzer`, `clangd`, `jdtls` and others that come as downloads rather than packages.

## Not planned

A bundled AI model, an account, telemetry, or a plugin needed for basic work.
