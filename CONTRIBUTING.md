# Contributing

Bug reports, language packs and plugins are the most useful things to send. For a larger change, open an issue first, so nobody builds something twice.

## The source

- `crates/phoenix-core`: the engine, with no interface. Packs, index, syntax check, suggestions, LSP, DAP, Git, ACP and MCP.
- `crates/phoenix`: the app.
- `crates/phoenix-plugins`: the plugins that come with it. `crates/phoenix-db`: databases.
- `packs`: 36 languages. `plugins`: manifests, the Python kit and examples.

```sh
cargo test --workspace
tools/build-packs target/ci-packs && cargo build -p phoenix
tools/smoke target/debug/phoenix target/ci-packs   # Linux: uses every command once, needs Xvfb, openbox and xdotool
tools/bench dist/Phoenix.app out                   # Mac: measures on Kubernetes
```

## A language

Copy a folder from [`packs/`](packs) and add its grammar to `packs/grammars.txt`:

```
pack.toml        name, extensions, comments, server, debugger and where to get them, run commands
highlights.scm   colours
symbols.scm      what search and Structure list
runnables.scm    what gets a run arrow
LICENSE          of the grammar, with where it came from
```

`syntax` says how far the grammar can be trusted to find mistakes (`full`, `brackets` or `off`), and `confirm` names the language's own parser, such as `gofmt -e`, which then has the last word. Try it on a few large repositories: a false alarm is worse than silence.

A server or debugger can name its `package`: `go:golang.org/x/tools/gopls`, `npm:pyright` or `pip:debugpy`. For anything else, `install` holds a command. `phoenix packs add ./my-pack` uses a pack without building the app.

## Other people's work

Phoenix must stay free of doubt about where it came from.

- Write it yourself, or take it from a project whose licence allows it, and say so. Do not copy code, icons, colours, texts or screenshots from other editors, whatever their licence says about reading them.
- `tools/licenses` collects every licence for the app and fails on a kind it does not know. GPL and AGPL code cannot go into the app.
- Names of other products appear only to say what Phoenix works with.

By sending a change you agree that it is given under the Apache License 2.0, as its section 5 says.

## Releases

Change `version` in `Cargo.toml`, say what is new in `CHANGELOG.md`, commit both with `Cargo.lock`, and push a tag with the same number. The update window shows that part of the changelog. GitHub Actions tests on Linux, builds on a Mac, installs the app from its disk image there, presses real shortcuts, and publishes only if all of that works. The steps are in [`tools/ci`](tools/ci).

This repository is also the Homebrew tap. `tools/cask` writes the cask, the Mac installs it with Homebrew, and the release commits it to `Casks/`. [docs/signing.md](docs/signing.md) says what is missing for notarised releases.
