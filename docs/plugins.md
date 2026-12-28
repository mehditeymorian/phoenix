# Plugins

## The eighteen that come with Phoenix

They are off until you add them under Settings > Plugins, and they are offered when you open a file they are for. Nothing is downloaded. Each is Phoenix's own work.

| Plugin | What it does |
|---|---|
| Review Changes | What changed since you last looked, committed or not |
| Agent Sessions | What Claude Code, Codex and Gemini CLI did in this project |
| GitHub | Pull requests, their checks, and the log of a failed run |
| Project Overview | What a project is made of and where it moves |
| Endpoints | Every route, found without building |
| Dependencies | Newer versions and known security holes |
| Secret Scan | Keys and passwords before they are committed |
| Project Linters | Runs the linters a project already uses |
| HTTP Client | Requests in `.http` files, with variables and chained answers |
| Vim Keys | Modes, operators, text objects, registers, macros |
| Docker | Containers, images, Compose and logs |
| Environment Files | Doubled and missing names in `.env` |
| Git Line Notes | Who changed this line, and fetching in the background |
| Bracket Colours | A colour for each depth |
| JSON Tools | Format, query, convert, write types |
| Text Tools | Case, encodings, hashes, series |
| Ignore Files | Why a file is ignored, and current templates |
| Log Colours | Levels and terminal colours |

Most are programs like yours: `phoenix plugin http` speaks the protocol below. Their source is in [`crates/phoenix-plugins`](../crates/phoenix-plugins), a good start for a plugin in Rust. Vim Keys, Bracket Colours, Log Colours and Git Line Notes only switch on abilities of the editor, because they act on every key or every drawn line.

**Review Changes** compares the project with the last time you looked, not with the last commit, so nothing an agent committed goes by unseen. It keeps that memory in Phoenix's cache, with Git objects and an index of its own: your repository, index and stashes are never touched.

**Agent Sessions** reads the files Claude Code, Codex and Gemini CLI keep in your home folder. Those formats are internal to each program and change, so what is not understood is left out.

**Dependencies** sends the names and versions of packages to the registries and to osv.dev, and only when you press the button. **GitHub** uses your own `gh` and changes nothing there. **Project Linters** runs configuration that belongs to the project, so it starts only when you ask.

Vim Keys reads mappings from `vimrc` in the settings folder, else `~/.ideavimrc`, else `~/.vimrc`. `:action Find Usages<CR>` runs any command by the name Find Command shows. Not there yet: block selection (Ctrl+V) and `:g` with anything but `d` and `s`.

## Writing one

A plugin is a folder with a `plugin.toml`. Settings > Plugins > **New plugin** writes a small working one.

- It can bring **files** alone: themes in `themes/`, languages in `packs/`, snippets in `plugin.toml`. Nothing runs.
- It can bring a **program** for commands, windows and problems. Any language works: the program reads and writes one JSON message per line on its standard input and output.

The program is started when it is first needed and stopped after ten quiet minutes. If it crashes or hangs, Phoenix does not. Its memory is listed in the status bar. It runs with your own rights, so add only plugins you trust.

## plugin.toml

```toml
id = "line-tools"            # letters, digits, - and _
name = "Line Tools"
version = "1.0.0"
description = "Sort and tidy lines."
api = 1                      # the protocol version it was written for
command = ["python3", "main.py"]
events = ["opened", "changed", "saved", "files"]
files = ["*.http"]           # its own files: opening one starts it
completes = true             # asked for completion in its own files,
completes_after = ["env"]    # and in others after one of these

[[commands]]                 # listed in Find Anything
id = "sort"
title = "Sort Lines"
keys = "cmd-alt-shift-s"     # optional; cmd is Control on Linux
languages = ["go"]           # optional

[[panels]]                   # a tool window, movable like any other
id = "todos"
title = "TODO List"
icon = "check"               # a name from crates/phoenix/assets/icons

[[snippets]]
prefix = "iferr"
title = "Return an error"
body = "if err != nil {\n\treturn ${1:err}\n}$0"
languages = ["go"]
```

Your own snippets go into `~/.config/phoenix-ide/snippets.toml`, as `[[snippet]]` entries of the same shape.

## In Python

Copy [`phoenix_plugin.py`](../plugins/phoenix_plugin.py) beside your `main.py`. It has no dependencies.

```python
from phoenix_plugin import app, ui

@app.command("sort")
def sort(context):
    app.replace_selection("\n".join(sorted(context["selection"].split("\n"))))

@app.panel("files")
def files():
    return ui.column(*[ui.row(p, action="open", value=p) for p in app.files()])

@app.action("open")
def open_file(path):
    app.open(path)

app.run()
```

[`todo-list`](../plugins/todo-list) and [`lines`](../plugins/lines) are complete examples.

## In any language

Messages are JSON-RPC 2.0, one per line. Write logs to standard error: Settings > Plugins shows them.

Phoenix sends these, without expecting an answer:

| Message | Contents |
|---|---|
| `start` | `api`, `root` (the project, or null), `folder` (the plugin) |
| `command` | `id`, `context`: `path`, `language`, `line`, `column`, `selection`, and for every caret `selections` and `words` |
| `panel/open`, `panel/close` | `id`. Answer the first with `panel/show` |
| `panel/action` | `panel`, `action`, `value` |
| `event` | `name`, `path`. `files` has no path: something changed on disk or in Git. Only plugins that already run hear it |
| `stop` | |

It asks this with an `id`, and waits 1.5 seconds for a `result`:

| Request | Contents | Result |
|---|---|---|
| `complete` | `path`, `line`, `before`: the start of the line | a list of `label`, `detail` |

You can send these without an `id`:

| Message | Contents |
|---|---|
| `message` | `text`, `error` |
| `status` | `text` for the status bar, empty to clear |
| `problems` | `path`, `items`: `line`, `message`, `severity` (`error`, `warning`, `info`), and `from`, `to` for a part of the line |
| `panel/show` | `id`, `tree` |
| `panel/reveal` | `id` |
| `decorate` | `path`, `items`: a `line` with `from`, `to`, `style`, or with `note`, or with `run`, `title`. Styles are the names theme files use |

And ask these with an `id`, to get a `result` or an `error`:

| Request | Contents | Result |
|---|---|---|
| `editor/text` | `path`, or null for the open file | the text, unsaved changes included |
| `editor/edit` | `path`, `edits`: `start`, `end` (characters), `text` | true. One undo step |
| `editor/replace_selection` | `text` | true |
| `editor/replace_selections` | `texts`, one for each caret; `words`: the word where nothing is selected | true |
| `editor/insert` | `texts`, one for each caret | true |
| `editor/scratch` | `extension`, `text` | true. Opens a new scratch file |
| `editor/open` | `path`, `line` | true |
| `editor/diff` | `title`, `path`, `old`, `new`; without `new` the file itself, which stays editable | true |
| `browser/open` | `url`, https only | true |
| `clipboard/read`, `clipboard/write` | `text` | the text, or true |
| `ask/pick` | `title`, `items`: `label`, `detail` | the index, or null |
| `ask/input` | `title`, `value` | the text, or null |
| `ask/confirm` | `title`, `text`, `button` | true or false |
| `project/files` | | paths |
| `project/search` | `pattern`, `regex`, `limit` | `path`, `line`, `text` |
| `project/symbols` | `query`, `limit` | `name`, `path`, `line` |
| `project/run` | `command` | true. Runs in the Run window |

While another project is in front, requests that open or ask something get an error, and the tab shows a dot.

Lines and columns count from 1. Paths are relative to the project unless absolute.

A window is a tree of these: `text`, `heading`, `markdown`, `code`, `button`, `input`, `check`, `row`, `table`, `progress`, `line`, and `bar` or `column` with `children`. Their fields are in the `Ui` class of `phoenix_plugin.py`. They are drawn natively, in the user's theme.

## Compatibility

`api` goes up only when something is removed or changes meaning, and Phoenix keeps speaking the versions before it. New messages and fields do not change the number, so ignore what you do not know.
