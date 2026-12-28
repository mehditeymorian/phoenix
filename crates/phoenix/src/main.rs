//! Phoenix: a native, light IDE for any language.
mod agent;
mod assets;
mod buffer;
mod database;
mod debug_panel;
mod dialogs;
mod diff;
mod editor;
mod editor_view;
mod grid;
mod keymap;
mod log_panel;
mod markdown;
mod merge_view;
mod panels;
mod picker;
mod plugins;
mod preview;
mod profile_view;
mod project;
mod projects;
mod settings;
mod terminal;
mod theme;
mod tree;
mod ui;
mod updates;
mod vim;
mod workspace;

use gpui::*;
use phoenix_core::lsp::Position;
use settings::Settings;
use std::path::PathBuf;
use theme::Theme;
use workspace::Workspace;

const HELP: &str = "Phoenix, a native IDE

  phoenix [folder] [file]   open a project, and a file in it
  phoenix file[:line] …     quick look: open files without a project
  phoenix mcp <folder>      serve a project's index to an agent over MCP
  phoenix packs             list language packs
  phoenix packs add <id|folder>
  phoenix packs remove <id>
  phoenix update            install the newest version (--check only looks, --again reinstalls)";

type Target = (PathBuf, Option<Position>);

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,phoenix=info,phoenix_core=info")).init();
    let args: Vec<String> = std::env::args().skip(1).filter(|a| !a.starts_with("-psn_")).collect();
    match args.first().map(String::as_str) {
        Some("mcp") => return finish(phoenix_core::mcp::run_stdio(args.get(1).map_or(".", String::as_str).as_ref())),
        Some("packs") => return finish(packs(&args[1..])),
        Some("update") => return finish(update(args.get(1).map_or("", String::as_str))),
        // A plugin that comes with Phoenix, in a process of its own.
        Some("plugin") => return finish(phoenix_plugins::run(args.get(1).map_or("", String::as_str))),
        Some("--help" | "-h" | "help") => return println!("{HELP}"),
        Some("--version" | "-V") => return println!("phoenix {}", env!("CARGO_PKG_VERSION")),
        _ => {}
    }
    let app = gpui_platform::application().with_assets(assets::Assets);
    // Files opened from Finder arrive as URLs, possibly before launch has finished.
    let (sender, mut urls) = futures::channel::mpsc::unbounded::<Vec<String>>();
    app.on_open_urls(move |list| {
        let _ = sender.unbounded_send(list);
    });
    app.on_reopen(|cx| {
        if cx.windows().is_empty() {
            open_window(None, Vec::new(), cx);
        }
    });
    let updated = phoenix_core::pack::Registry::open().follow_catalog();
    if !updated.is_empty() {
        log::info!("languages updated with the app: {}", updated.join(", "));
    }
    app.run(move |cx: &mut App| {
        assets::load_fonts(cx);
        cx.set_global(Settings::load());
        cx.set_global(Theme::pick(Settings::of(cx), cx.window_appearance()));
        keymap::bind(cx);
        keymap::menus(cx);
        cx.on_action(|_: &keymap::Quit, cx| cx.quit());
        cx.on_action(|_: &keymap::OpenFolder, cx| {
            let paths = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Open".into()) });
            cx.spawn(async move |cx| {
                if let Ok(Ok(Some(paths))) = paths.await {
                    cx.update(|cx| paths.into_iter().for_each(|p| open_window(Some(p), Vec::new(), cx)));
                }
            })
            .detach();
        });
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() && !cfg!(target_os = "macos") {
                cx.quit();
            }
        })
        .detach();
        cx.spawn(async move |cx| {
            use futures::StreamExt;
            while let Some(list) = urls.next().await {
                let paths: Vec<PathBuf> = list.iter().filter_map(|u| phoenix_core::lsp::uri_to_path(u)).collect();
                cx.update(|cx| open_paths(paths.into_iter().map(|p| (p, None)).collect(), cx));
            }
        })
        .detach();
        updates::watch(cx);
        let targets: Vec<Target> = args.iter().map(|a| target(a)).collect();
        if targets.is_empty() {
            // Reopen the last project, as the user left it.
            open_window(settings::recent_projects().into_iter().next(), Vec::new(), cx);
        } else {
            open_paths(targets, cx);
        }
        cx.activate(true);
    });
}

fn finish(result: anyhow::Result<()>) {
    if let Err(error) = result {
        eprintln!("phoenix: {error:#}");
        std::process::exit(1);
    }
}

/// `path`, `path:line` or `path:line:column`.
fn target(argument: &str) -> Target {
    let path = PathBuf::from(argument);
    if path.exists() {
        return (path, None);
    }
    let mut parts = argument.split(':');
    let path = PathBuf::from(parts.next().unwrap_or_default());
    let mut number = || parts.next().and_then(|n| n.parse::<u32>().ok()).map(|n| n.saturating_sub(1));
    let line = number();
    let column = number().unwrap_or(0);
    (path, line.map(|line| Position { line, column }))
}

/// Folders open as projects, with the files given from inside them. Other files share one quick-look window.
fn open_paths(targets: Vec<Target>, cx: &mut App) {
    let full = |p: PathBuf| p.canonicalize().unwrap_or(p);
    let (folders, mut files): (Vec<_>, Vec<_>) = targets.into_iter().map(|(p, at)| (full(p), at)).partition(|(p, _)| p.is_dir());
    for (folder, _) in folders {
        let (inside, others) = files.into_iter().partition(|(p, _)| p.starts_with(&folder));
        files = others;
        open_window(Some(folder), inside, cx);
    }
    if !files.is_empty() {
        open_window(None, files, cx);
    }
}

pub fn open_window(root: Option<PathBuf>, files: Vec<Target>, cx: &mut App) {
    open(root, None, files, None, cx);
}

/// Opens a project where another window is, and closes that one once the new one shows.
pub fn open_in_place(root: PathBuf, replace: Option<(AnyWindowHandle, WindowBounds)>, cx: &mut App) {
    open(Some(root), None, Vec::new(), replace, cx);
}

/// Another window over a project that is already open. They share everything but their layout.
pub fn open_project_window(project: Entity<project::Project>, files: Vec<Target>, cx: &mut App) {
    let root = project.read(cx).root.clone();
    open(root, Some(project), files, None, cx);
}

fn open(root: Option<PathBuf>, over: Option<Entity<project::Project>>, files: Vec<Target>, replace: Option<(AnyWindowHandle, WindowBounds)>, cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(if root.is_some() { 1440. } else { 1000. }), px(900.)), cx);
    let title = root.as_ref().and_then(|r| r.file_name()).map_or("Phoenix".into(), |n| n.to_string_lossy().to_string());
    let options = WindowOptions {
        window_bounds: Some(replace.as_ref().map_or(WindowBounds::Windowed(bounds), |r| r.1)),
        titlebar: Some(TitlebarOptions { title: Some(title.into()), appears_transparent: true, traffic_light_position: Some(point(px(13.), px(13.))) }),
        window_min_size: Some(size(px(640.), px(420.))),
        app_owns_titlebar_drag: true,
        ..Default::default()
    };
    let opened = cx.open_window(options, move |window, cx| {
        let restore = files.is_empty() || (root.is_some() && over.is_none());
        let workspace = cx.new(|cx| match over {
            Some(project) => Workspace::over(project, window, cx),
            None => Workspace::new(root, window, cx),
        });
        workspace.update(cx, |w, cx| {
            window.focus(&w.focus, cx);
            if restore {
                w.restore_session(window, cx);
            }
            for (path, at) in &files {
                w.open_path(path, *at, false, window, cx);
            }
            cx.observe_window_appearance(window, |_, window, cx| {
                settings::apply_theme(window, cx);
            })
            .detach();
        });
        workspace
    });
    cx.spawn(async move |cx| match opened.await {
        Err(error) => log::error!("window: {error:#}"),
        Ok(_) => {
            if let Some((old, _)) = replace {
                let _ = old.update(cx, |_, window, _| window.remove_window());
            }
        }
    })
    .detach();
}

fn update(how: &str) -> anyhow::Result<()> {
    use phoenix_core::update;
    let release = update::latest()?;
    let newer = update::is_newer(&release);
    if how == "--check" || !(newer || how == "--again") {
        println!("Phoenix {}{}", release.version, if newer { format!(" is available. You have {}.", update::VERSION) } else { " is the newest version.".into() });
        return Ok(());
    }
    let app = update::bundle().ok_or_else(|| anyhow::anyhow!("this copy is not an app that can be replaced"))?;
    println!("Downloading Phoenix {}…", release.version);
    update::install(&release, &app)?;
    println!("Phoenix {} is in {}. A running Phoenix changes over when it restarts.", release.version, app.display());
    Ok(())
}

fn packs(args: &[String]) -> anyhow::Result<()> {
    let registry = phoenix_core::pack::Registry::open();
    match args {
        [] => {
            for (pack, _) in phoenix_core::pack::catalog() {
                println!("{} {:14} {}", if registry.is_installed(&pack.id) { "installed" } else { "         " }, pack.id, pack.name);
            }
            Ok(())
        }
        [verb, id] if verb == "add" && std::path::Path::new(id).join("pack.toml").exists() => registry.install_from(id.as_ref()),
        [verb, ids @ ..] if verb == "add" => ids.iter().try_for_each(|id| registry.install(id)),
        [verb, ids @ ..] if verb == "remove" => ids.iter().try_for_each(|id| registry.uninstall(id)),
        _ => anyhow::bail!("{HELP}"),
    }
}
