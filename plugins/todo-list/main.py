import re
from itertools import groupby

from phoenix_plugin import app, ui

MARK = re.compile(r"\b(TODO|FIXME|HACK)\b(?:\(([^)]*)\))?[:\s]*(.*)")
show = {"TODO": True, "FIXME": True, "HACK": True}


@app.panel("todos")
def todos():
    found = []
    for hit in app.search(r"\b(TODO|FIXME|HACK)\b", regex=True, limit=2000):
        mark = MARK.search(hit["text"])
        if mark and show[mark[1]]:
            text = mark[3].strip(" */->") or hit["text"].strip()
            found.append((hit["path"], hit["line"], mark[1], f"{text}, {mark[2]}" if mark[2] else text))
    app.status(f"{len(found)} to do" if found else "")
    rows = [ui.bar(*[ui.check(name, on, "toggle", name) for name, on in show.items()])]
    for path, items in groupby(found, key=lambda f: f[0]):
        rows.append(ui.heading(path))
        rows += [ui.row(text, detail=str(line), icon="problems" if kind == "FIXME" else "bulb", action="open", value=[path, line]) for _, line, kind, text in items]
    if not found:
        rows.append(ui.text("Nothing left to do.", muted=True))
    return ui.column(*rows)


@app.action("toggle")
def toggle(name):
    show[name] = not show[name]
    app.refresh("todos")


@app.action("open")
def open_line(place):
    app.open(*place)


@app.on("saved")
def saved(path):
    app.refresh("todos")


app.run()
