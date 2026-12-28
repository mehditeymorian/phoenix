import random

from phoenix_plugin import app

CHANGES = {
    "Sort": lambda lines: sorted(lines, key=str.lower),
    "Sort by length": lambda lines: sorted(lines, key=len),
    "Reverse": lambda lines: lines[::-1],
    "Remove repeated": lambda lines: list(dict.fromkeys(lines)),
    "Shuffle": lambda lines: random.sample(lines, len(lines)),
    "Number": lambda lines: [f"{i}. {line}" for i, line in enumerate(lines, 1)],
}


def change(context, name):
    if not context["selection"]:
        return app.message("Select some lines first")
    end = "\n" if context["selection"].endswith("\n") else ""
    app.replace_selection("\n".join(CHANGES[name](context["selection"].rstrip("\n").split("\n"))) + end)


@app.command("sort")
def sort(context):
    change(context, "Sort")


@app.command("unique")
def unique(context):
    change(context, "Remove repeated")


@app.command("more")
def more(context):
    names = list(CHANGES)
    chosen = app.pick("Change lines", names)
    if chosen is not None:
        change(context, names[chosen])


app.run()
