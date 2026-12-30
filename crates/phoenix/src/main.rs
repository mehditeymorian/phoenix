//! Phoenix: a fast native window into your projects.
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
mod history_view;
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
mod shell;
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
use shell::Shell;

const HELP: &str = "Phoenix, a fast look into your projects

  phoenix                   what was open last time
  phoenix [folder …] [file] open projects as tabs of one window, and a file
  phoenix file[:line] …     quick look: open files without a project
  phoenix mcp <folder>      serve a project's index to an agent over MCP
  phoenix check [path …]    look for syntax errors, in this folder unless told otherwise
  phoenix resolve [folder]  settle the conflicts of a merge or rebase that have only one answer (--likely takes
                            the probable ones too, --dry only tells)
  phoenix packs             list language packs
  phoenix packs add <id|folder>
  phoenix packs remove <id>
  phoenix update            install the newest version (--check only looks, --again reinstalls)";

pub type Target = (PathBuf, Option<Position>);

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,phoenix=info,phoenix_core=info")).init();
    let args: Vec<String> = std::env::args().skip(1).filter(|a| !a.starts_with("-psn_")).collect();
    // `phoenix check | head` ends quietly, as other commands do, when nobody reads on.
    if matches!(args.first().map(String::as_str), Some("packs" | "check" | "resolve" | "--help" | "-h" | "help")) {
        // SAFETY: nothing else runs yet, and this only puts back what the system does by itself.
        unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    }
    match args.first().map(String::as_str) {
        Some("mcp") => return finish(phoenix_core::mcp::run_stdio(args.get(1).map_or(".", String::as_str).as_ref())),
        Some("packs") => return finish(packs(&args[1..])),
        Some("check") => return finish(check(&args[1..])),
        Some("resolve") => return finish(resolve(&args[1..])),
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
        if shell::shells(cx).is_empty() {
            open_last(cx);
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
        // Here and not in a project's window, so that it also works while none is open.
        cx.on_action(|_: &keymap::CheckUpdates, cx| cx.defer(updates::look));
        cx.on_action(|_: &keymap::OpenFolder, cx| {
            let paths = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Open".into()) });
            cx.spawn(async move |cx| {
                if let Ok(Ok(Some(paths))) = paths.await {
                    cx.update(|cx| paths.into_iter().for_each(|p| shell::go_to(p, false, Vec::new(), cx)));
                }
            })
            .detach();
        });
        cx.on_window_closed(|cx, _| {
            if shell::shells(cx).is_empty() && !cfg!(target_os = "macos") {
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
            open_last(cx);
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

/// Everything that was open last time, or the project used last.
fn open_last(cx: &mut App) {
    let windows = shell::saved();
    if windows.is_empty() {
        return open_window(settings::recent_projects().into_iter().take(1).collect(), 0, Vec::new(), cx);
    }
    for (projects, active) in windows {
        open_window(projects, active, Vec::new(), cx);
    }
}

/// Folders open as projects, with the files given from inside them. Other files share one quick look.
fn open_paths(targets: Vec<Target>, cx: &mut App) {
    let full = |p: PathBuf| p.canonicalize().unwrap_or(p);
    let (folders, mut files): (Vec<_>, Vec<_>) = targets.into_iter().map(|(p, at)| (full(p), at)).partition(|(p, _)| p.is_dir());
    let mut folders: Vec<PathBuf> = folders.into_iter().map(|f| f.0).collect();
    if shell::shells(cx).is_empty() && folders.len() > 1 && settings::Settings::of(cx).projects_in != "windows" {
        // Several at once start as the tabs of one window, the first in front.
        let (inside, others) = files.into_iter().partition(|(p, _)| p.starts_with(&folders[0]));
        files = others;
        open_window(std::mem::take(&mut folders), 0, inside, cx);
    }
    for folder in folders {
        let (inside, others) = files.into_iter().partition(|(p, _)| p.starts_with(&folder));
        files = others;
        shell::go_to(folder, false, inside, cx);
    }
    // A file of a project that is open belongs there.
    let roots = shell::open_roots(cx);
    let mut loose = Vec::new();
    for file in files {
        match roots.iter().filter(|r| file.0.starts_with(r)).max_by_key(|r| r.as_os_str().len()) {
            Some(root) => shell::go_to(root.clone(), false, vec![file], cx),
            None => loose.push(file),
        }
    }
    if !loose.is_empty() {
        open_window(Vec::new(), 0, loose, cx);
    }
}

/// One window with these projects as tabs, or a quick look when there are none.
pub fn open_window(roots: Vec<PathBuf>, active: usize, files: Vec<Target>, cx: &mut App) {
    let title = roots.get(active).and_then(|r| r.file_name()).map(|n| n.to_string_lossy().to_string());
    let wide = !roots.is_empty();
    let roots = roots.into_iter().map(|r| r.canonicalize().unwrap_or(r)).collect();
    open(title, wide, cx, move |window, cx| Shell::new(roots, active, files, window, cx));
}

/// Another window over a project that is already open. They share everything but their layout.
pub fn open_project_window(project: Entity<project::Project>, files: Vec<Target>, cx: &mut App) {
    let title = project.read(cx).root.as_ref().and_then(|r| r.file_name()).map(|n| n.to_string_lossy().to_string());
    open(title, true, cx, move |window, cx| Shell::over(project, files, window, cx));
}

fn open(title: Option<String>, wide: bool, cx: &mut App, build: impl FnOnce(&mut Window, &mut Context<Shell>) -> Shell + 'static) {
    let bounds = Bounds::centered(None, size(px(if wide { 1440. } else { 1000. }), px(900.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions { title: Some(title.unwrap_or("Phoenix".into()).into()), appears_transparent: true, traffic_light_position: Some(point(px(13.), px(13.))) }),
        window_min_size: Some(size(px(640.), px(420.))),
        app_owns_titlebar_drag: true,
        ..Default::default()
    };
    let opened = cx.open_window(options, move |window, cx| {
        cx.new(|cx| {
            cx.observe_window_appearance(window, |_, window, cx| settings::apply_theme(window, cx)).detach();
            build(window, cx)
        })
    });
    cx.spawn(async move |_| if let Err(error) = opened.await { log::error!("window: {error:#}") }).detach();
}

/// Prints problems the way compilers do. Languages that are not added yet are taken from the app.
fn check(args: &[String]) -> anyhow::Result<()> {
    use phoenix_core::{check, lsp::Severity, pack};
    let packs = pack::Registry::everything();
    let mut files = Vec::new();
    let here = [String::from(".")];
    for path in if args.is_empty() { &here[..] } else { args } {
        anyhow::ensure!(std::path::Path::new(path).exists(), "{path} does not exist");
        files.extend(ignore::WalkBuilder::new(path).hidden(false).filter_entry(|e| e.file_name() != ".git").build().flatten().filter(|e| e.file_type().is_some_and(|t| t.is_file())).map(|e| e.into_path()));
    }
    let checked = check::check_files(&packs, &files, &Default::default());
    let mut wrong = 0;
    for (path, items) in &checked {
        wrong += items.iter().any(|d| d.severity == Severity::Error) as usize;
        for d in items {
            println!("{}:{}:{}: {}: {}", path.display(), d.start.line + 1, d.start.column + 1, if d.severity == Severity::Error { "error" } else { "warning" }, d.message);
        }
    }
    eprintln!("{} files checked, {wrong} with syntax errors", checked.len());
    if wrong > 0 { std::process::exit(1) }
    Ok(())
}

/// Leaves with 1 while conflicts remain, so that a script or an agent knows there is more to do.
fn resolve(args: &[String]) -> anyhow::Result<()> {
    let (options, folders): (Vec<&String>, Vec<&String>) = args.iter().partition(|a| a.starts_with("--"));
    if let Some(other) = options.iter().find(|o| !["--likely", "--dry"].contains(&o.as_str())) {
        anyhow::bail!("{other} is not an option. There are --likely and --dry.");
    }
    let has = |name: &str| options.iter().any(|o| *o == name);
    let folder = folders.first().map_or(".", |f| f.as_str());
    let repo = phoenix_core::git::Repo::find(folder.as_ref()).ok_or_else(|| anyhow::anyhow!("{folder} is not in a git repository"))?;
    let packs = phoenix_core::pack::Registry::everything();
    let reports = repo.resolve_known(Some(&packs), has("--likely"), !has("--dry"))?;
    if reports.is_empty() {
        println!("There are no conflicts");
    }
    for report in &reports {
        match report.left {
            0 => println!("{}: resolved", report.path),
            left => println!("{}: {left} left", report.path),
        }
        report.reasons.iter().for_each(|why| println!("    {why}"));
    }
    if reports.iter().any(|r| r.left > 0) { std::process::exit(1) }
    Ok(())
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
    update::install(&release, &app, &Default::default())?;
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
