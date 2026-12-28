# Plugins

## The ten that come with Phoenix

They are off until you add them under Settings > Plugins, and they are offered when you open a file they are for. Nothing is downloaded. Each is Phoenix's own work, made for the same need as a well-known JetBrains plugin.

| Plugin | Does the work of | What it costs there |
|---|---|---|
| HTTP Client | HTTP Client | needs a paid IDE |
| Vim Keys | IdeaVim | free |
| Docker | Docker | free |
| Environment Files | .env files | free |
| Git Line Notes | GitToolBox | partly paid |
| Rainbow Brackets | Rainbow Brackets | partly paid |
| JSON Tools | Advanced JSON Studio | partly paid |
| Text Tools | String Manipulation | free |
| Ignore Files | .ignore | free |
| Log Colours | ANSI Highlighter Premium | paid |

Most are programs like yours: `phoenix plugin http` speaks the protocol below. Their source is in [`crates/phoenix-plugins`](../crates/phoenix-plugins), a good start for a plugin in Rust. Vim Keys, Rainbow Brackets, Log Colours and Git Line Notes only switch on abilities of the editor, because they act on every key or every drawn line.

Vim Keys reads mappings from `vimrc` in the settings folder, else `~/.ideavimrc`, else `~/.vimrc`. `:action Find Usages<CR>` runs any command by the name Find Action shows. Not there yet: block selection (Ctrl+V) and `:g` with anything but `d` and `s`.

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
events = ["opened", "changed", "saved"]
files = ["*.http"]           # its own files: opening one starts it
completes = true             # asked for completion in its own files,
completes_after = ["env"]    # and in others after one of these

[[commands]]                 # listed in Search Everywhere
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
| `event` | `name`, `path` |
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
| `problems` | `path`, `items`: `line`, `message`, `severity` (`error`, `warning`, `info`) |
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
| `clipboard/read`, `clipboard/write` | `text` | the text, or true |
| `ask/pick` | `title`, `items`: `label`, `detail` | the index, or null |
| `ask/input` | `title`, `value` | the text, or null |
| `ask/confirm` | `title`, `text`, `button` | true or false |
| `project/files` | | paths |
| `project/search` | `pattern`, `regex`, `limit` | `path`, `line`, `text` |
| `project/symbols` | `query`, `limit` | `name`, `path`, `line` |
| `project/run` | `command` | true. Runs in the Run window |

Lines and columns count from 1. Paths are relative to the project unless absolute.

A window is a tree of these: `text`, `heading`, `markdown`, `code`, `button`, `input`, `check`, `row`, `table`, `progress`, `line`, and `bar` or `column` with `children`. Their fields are in the `Ui` class of `phoenix_plugin.py`. They are drawn natively, in the user's theme.

## Compatibility

`api` goes up only when something is removed or changes meaning, and Phoenix keeps speaking the versions before it. New messages and fields do not change the number, so ignore what you do not know.
