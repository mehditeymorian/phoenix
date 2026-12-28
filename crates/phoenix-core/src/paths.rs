//! Where Phoenix keeps things. Caches can be deleted at any time; config is the user's.
use std::path::{Path, PathBuf};

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("PHOENIX_CONFIG") {
        return dir.into();
    }
    home().join(".config/phoenix-ide")
}

pub fn cache_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("PHOENIX_CACHE") {
        return dir.into();
    }
    if cfg!(target_os = "macos") { home().join("Library/Caches/phoenix-ide") } else { home().join(".cache/phoenix-ide") }
}

/// Language servers and debuggers that Phoenix installed. Large, and easily fetched again.
pub fn tools_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("PHOENIX_TOOLS") {
        return dir.into();
    }
    if cfg!(target_os = "macos") { home().join("Library/Application Support/phoenix-ide/tools") } else { home().join(".local/share/phoenix-ide/tools") }
}

/// Installed language packs.
pub fn packs_dir() -> PathBuf {
    config_dir().join("packs")
}

/// Packs that ship beside the app but are not active until installed.
pub fn catalog_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("PHOENIX_CATALOG") {
        return Some(dir.into());
    }
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let dir = exe.parent()?;
    [dir.join("../Resources/packs"), dir.join("packs"), dir.join("../share/phoenix/packs")]
        .into_iter()
        .find(|p| p.is_dir())
}

/// A short, stable, readable name for a project's cache folder.
pub fn project_key(root: &Path) -> String {
    let text = root.to_string_lossy();
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in text.bytes() {
        hash = (hash ^ byte as u64).wrapping_mul(0x100000001b3);
    }
    let name = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    format!("{name}-{hash:016x}")
}

pub fn project_cache(root: &Path) -> PathBuf {
    cache_dir().join("projects").join(project_key(root))
}

/// Finds a program the way a login shell would. Apps started from the Dock get a bare PATH, so the
/// usual tool folders are searched as well.
pub fn which(program: &str) -> Option<PathBuf> {
    if program.contains('/') {
        let path = PathBuf::from(program);
        return path.is_file().then_some(path);
    }
    search_path().into_iter().map(|dir| dir.join(program)).find(|p| p.is_file())
}

pub fn search_path() -> Vec<PathBuf> {
    // What the user installed through Phoenix comes first. It holds only servers and debuggers.
    let mut dirs = vec![tools_dir().join("bin")];
    dirs.extend(std::env::var_os("PATH").iter().flat_map(std::env::split_paths));
    let home = home();
    let extra = [
        home.join("go/bin"),
        home.join(".cargo/bin"),
        home.join(".local/bin"),
        home.join(".bun/bin"),
        home.join(".volta/bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/go/bin"),
        PathBuf::from("/usr/local/bin"),
    ];
    for dir in extra {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// PATH for child processes, including the folders above.
pub fn child_path() -> std::ffi::OsString {
    std::env::join_paths(search_path()).unwrap_or_default()
}
