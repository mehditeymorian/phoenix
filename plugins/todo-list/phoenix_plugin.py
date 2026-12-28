"""Everything a Phoenix plugin needs, in one file without dependencies. Copy it beside your main.py.

    from phoenix_plugin import app, ui

    @app.command("shout")
    def shout(context):
        app.replace_selection(context["selection"].upper())

    app.run()

The protocol underneath is plain JSON, one message per line. docs/plugins.md describes it for other languages.
"""
import json
import sys
import traceback


class App:
    def __init__(self):
        self.root = None
        self._commands, self._panels, self._actions, self._events = {}, {}, {}, {}
        self._next, self._waiting, self._complete = 1, [], lambda context: []

    # ---- what you write

    def command(self, id):
        """Runs when the command is chosen. Gets the context: path, language, line, column, selection."""
        return lambda f: self._commands.setdefault(id, f)

    def panel(self, id):
        """Returns what the window shows, built with `ui`."""
        return lambda f: self._panels.setdefault(id, f)

    def action(self, name):
        """Runs when something with this action is clicked or entered. Gets its value."""
        return lambda f: self._actions.setdefault(name, f)

    def on(self, event):
        """Runs on `opened`, `changed` or `saved`, if plugin.toml lists it. Gets the file's path."""
        return lambda f: self._events.setdefault(event, f)

    def complete(self, f):
        """Gives names for completion, as strings or (name, detail). Gets path, line and before, the start of the line."""
        self._complete = f
        return f

    # ---- what you can ask for

    def text(self, path=None):
        """A file's text, unsaved changes included. Without a path, the open file."""
        return self.call("editor/text", path=path)

    def edit(self, edits, path=None):
        """Changes text. Each edit is (start, end, text), as character positions. One undo step."""
        return self.call("editor/edit", path=path, edits=[{"start": a, "end": b, "text": t} for a, b, t in edits])

    def replace_selection(self, text):
        return self.call("editor/replace_selection", text=text)

    def open(self, path, line=None):
        """Opens a file. Lines count from 1."""
        return self.call("editor/open", path=path, line=line)

    def pick(self, title, items):
        """Lets the user choose. Items are strings or (label, detail). Gives the index, or None."""
        return self.call("ask/pick", title=title, items=[{"label": i} if isinstance(i, str) else {"label": i[0], "detail": i[1]} for i in items])

    def input(self, title, value=""):
        """Asks for a line of text. None if the user cancels."""
        return self.call("ask/input", title=title, value=value)

    def confirm(self, title, text, button="OK"):
        return self.call("ask/confirm", title=title, text=text, button=button)

    def files(self):
        """Every file of the project, from the index."""
        return self.call("project/files")

    def search(self, pattern, regex=False, limit=500):
        """Searches all text. Gives dicts with path, line and text."""
        return self.call("project/search", pattern=pattern, regex=regex, limit=limit)

    def symbols(self, query, limit=100):
        return self.call("project/symbols", query=query, limit=limit)

    def run(self, command=None):
        """Without arguments, starts the plugin: the last line of main.py.
        With a command, runs it in the Run window, where the user sees it."""
        return self._loop() if command is None else self.call("project/run", command=command)

    def message(self, text, error=False):
        self.notify("message", text=str(text), error=error)

    def status(self, text):
        """A few words in the status bar. Empty to clear."""
        self.notify("status", text=text)

    def problems(self, path, items):
        """Marks lines. Items are (line, message) or (line, message, "warning"). Lines count from 1."""
        self.notify("problems", path=path, items=[{"line": i[0], "message": i[1], "severity": i[2] if len(i) > 2 else "error"} for i in items])

    def decorate(self, path, marks):
        """Draws on a file, in place of what this plugin drew there before. Marks are dicts with a line from 1 and
        from, to and style (a colour, columns in UTF-8 bytes), or note (words after the line), or run and title (a
        mark in the margin that runs a command)."""
        self.notify("decorate", path=path, items=marks)

    def scratch(self, extension, text):
        """Opens a new scratch file."""
        return self.call("editor/scratch", extension=extension, text=text)

    def copy(self, text):
        return self.call("clipboard/write", text=text)

    def reveal(self, panel):
        """Brings a window to the front."""
        self.notify("panel/reveal", id=panel)

    def refresh(self, panel):
        """Draws a window again."""
        if panel in self._panels:
            self.notify("panel/show", id=panel, tree=self._panels[panel]())

    # ---- how it works

    def _send(self, message):
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", **message}) + "\n")
        sys.stdout.flush()

    def notify(self, method, **params):
        self._send({"method": method, "params": params})

    def call(self, method, **params):
        id, self._next = self._next, self._next + 1
        self._send({"id": id, "method": method, "params": params})
        # Anything else that arrives meanwhile waits its turn.
        while (message := self._read()) is not None:
            if message.get("id") == id and "method" not in message:
                if message.get("error"):
                    raise RuntimeError(message["error"]["message"])
                return message.get("result")
            self._waiting.append(message)
        sys.exit()

    def _read(self):
        line = sys.stdin.readline()
        return json.loads(line) if line else None

    def _handle(self, message):
        method, params = message.get("method"), message.get("params") or {}
        if method == "start":
            self.root = params["root"]
        elif method == "stop":
            sys.exit()
        elif method == "command":
            self._commands[params["id"]](params["context"])
        elif method == "panel/open":
            self.refresh(params["id"])
        elif method == "panel/action":
            self._actions[params["action"]](params.get("value"))
        elif method == "complete":
            found = [i if isinstance(i, (list, tuple)) else (i, "") for i in self._complete(params)]
            self._send({"id": message["id"], "result": [{"label": i[0], "detail": i[1]} for i in found]})
        elif method == "event":
            self._events[params["name"]](params["path"])

    def _loop(self):
        while True:
            message = self._waiting.pop(0) if self._waiting else self._read()
            if message is None:
                return
            try:
                self._handle(message)
            except Exception as error:
                traceback.print_exc()
                self.message(f"{type(error).__name__}: {error}", error=True)


class Ui:
    """Pieces of a window. They are drawn natively, in the user's theme."""

    def text(self, text, muted=False):
        return {"type": "text", "text": str(text), "muted": muted}

    def heading(self, text):
        return {"type": "heading", "text": str(text)}

    def markdown(self, text):
        return {"type": "markdown", "text": text}

    def code(self, text, language=""):
        return {"type": "code", "text": text, "language": language}

    def button(self, text, action, value=None, primary=False):
        return {"type": "button", "text": text, "action": action, "value": value, "primary": primary}

    def input(self, id, hint="", value="", action=None):
        """A field. Enter sends its text to the action."""
        return {"type": "input", "id": id, "hint": hint, "value": value, "action": action or id}

    def check(self, text, on, action, value=None):
        return {"type": "check", "text": text, "on": on, "action": action, "value": value}

    def row(self, text, detail="", icon="", action=None, value=None, indent=0, tone="", tools=()):
        """One line of a list. The tone is good, waiting or bad. Tools are small buttons: (icon, hint, action)."""
        tools = [{"icon": i, "hint": h, "action": a} for i, h, a in tools]
        return {"type": "row", "text": str(text), "detail": str(detail), "icon": icon, "action": action, "value": value, "indent": indent, "tone": tone, "tools": tools}

    def bar(self, *children):
        """Pieces side by side."""
        return {"type": "bar", "children": list(children)}

    def column(self, *children):
        return {"type": "column", "children": list(children)}

    def table(self, columns, rows):
        return {"type": "table", "columns": list(columns), "rows": [[None if c is None else str(c) for c in r] for r in rows]}

    def progress(self, share):
        """From 0 to 1."""
        return {"type": "progress", "share": share}

    def line(self):
        return {"type": "line"}


app = App()
ui = Ui()
