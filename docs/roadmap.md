# Roadmap

What comes from watching people use JetBrains IDEs: keep what they love, fix what they complain about.
Researched in December 2026.

| Area | What people say about JetBrains | What Phoenix does | State |
|---|---|---|---|
| Merging | The dialog is modal, resolved files [vanish from the list](https://youtrack.jetbrains.com/issue/IJPL-165737), Accept is [easy to hit by accident](https://youtrack.jetbrains.com/issue/IJPL-252210), and the [last click is one too many](https://youtrack.jetbrains.com/issue/IJPL-263985) | A tab, not a dialog. Resolved files stay, each with Undo. Buttons are always visible. Unfinished work survives a restart. Sides carry branch names, also in a rebase | 0.2 |
| Tool windows | [Fewer places in the new UI](https://youtrack.jetbrains.com/issue/IJPL-148063), and [detached windows lack tools](https://youtrack.jetbrains.com/issue/IJPL-52879) | Six places, drag to move, named layouts, and second windows that are complete | 0.2 |
| Databases | [Introspection is the top complaint](https://blog.jetbrains.com/datagrip/2026/11/03/datagrip-and-database-tools-user-experience-survey-3-results/) about speed, and it gets in the way of queries | Schemas are read on a connection of their own, one schema at a time. Read-only is enforced by the server | 0.2 |
| Themes | Themes need a plugin | A colour editor that applies as you type. Imports VS Code and JetBrains themes | 0.2 |
| Documents | The Markdown preview is a browser | Drawn natively: Markdown, CSV, SVG, pictures | 0.2 |
| Plugins | [APIs change every release](https://plugins.jetbrains.com/docs/intellij/api-changes-list.html), and a bad plugin slows the whole IDE | Plugins are separate programs speaking a [small versioned protocol](plugins.md) | 0.3 |
| Debugging | [Variables block stepping](https://youtrack.jetbrains.com/issue/GO-11137); profiling a normal run [took years to arrive](https://youtrack.jetbrains.com/issue/GO-7101) | Values load after the stop is shown. Any run can be profiled. A slow condition says that it is the slow part | 0.3 |
| Indexing | [Nobody can tell why it re-indexes](https://news.ycombinator.com/item?id=48185188), and it takes every core | Says what changed and why, uses four threads at most, and can be paused. A new language reads only its own files | 0.4 |
| Languages | [Choosing an interpreter](https://intellij-support.jetbrains.com/hc/en-us/community/posts/22672224105106-Python-Interpreter-Management-is-a-bit-of-a-mess) is a chore. Lighter editors [download programs without asking](https://github.com/zed-industries/zed/issues/12589) | The nearest `.venv` is used. Servers and debuggers are installed when you say so, after showing the command, and the version before stays | 0.4 |
| Saving | GoLand saves by itself and trusts [Local History](https://www.jetbrains.com/help/go/local-history.html) to undo it, but clears that history on every update | The same pair. History survives updates, and saving by itself never reformats while you type | 0.5 |
| Opening on a Mac | Apps that are not notarised are refused, and [Homebrew no longer helps](https://github.com/Homebrew/brew/issues/20755) | An install script and updates from inside the app, neither of which macOS refuses | 0.5 |
| Ten useful plugins | Bracket colours and blame styles [cost money](https://plugins.jetbrains.com/plugin/10080-rainbow-brackets), the HTTP client needs a paid IDE, `.ignore` templates grow old, Docker's client falls behind the daemon | All free and part of the app, off until added. Templates come fresh from GitHub, and Docker is the user's own command | 0.6 |

| Working with agents | Diffs show what is not committed, but agents commit; several agents mean several windows | Review compares with the last time you looked. Projects and worktrees are tabs of one window | 0.7 |

Found in GoLand and added in 0.5: bookmarks, recent locations, TODO comments, paste from history, scratch files, quick definition, sticky lines, the problems widget, project switching, custom shortcuts.

## Later

- From GoLand, not there yet: soft wrap, structural search, call hierarchy, file watchers, run configurations you edit by hand.

- Notarisation, which needs a paid Apple Developer account.
- Coverage for Python and JavaScript, and a debugger for Node.
- TypeScript 7 brings its own language server. It should replace `typescript-language-server`, which only works with version 6.
- Installing `rust-analyzer`, `clangd`, `jdtls` and others that come as downloads rather than packages.

## Not planned

A bundled AI model, an account, telemetry, or a plugin needed for basic work.
