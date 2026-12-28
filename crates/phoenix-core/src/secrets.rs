//! Passwords. On a Mac they live in the Keychain; elsewhere in a file only the user can read.
use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::io::Write;
use std::process::{Command, Stdio};

const SERVICE: &str = "Phoenix IDE";

fn file() -> std::path::PathBuf {
    crate::paths::config_dir().join("secrets.toml")
}

fn read_file() -> BTreeMap<String, String> {
    std::fs::read_to_string(file()).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default()
}

fn write_file(map: &BTreeMap<String, String>) -> Result<()> {
    std::fs::create_dir_all(crate::paths::config_dir())?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    Ok(options.open(file())?.write_all(toml::to_string(map)?.as_bytes())?)
}

pub fn get(name: &str) -> Option<String> {
    if !cfg!(target_os = "macos") {
        return read_file().remove(name);
    }
    let output = Command::new("security").args(["find-generic-password", "-s", SERVICE, "-a", name, "-w"]).stderr(Stdio::null()).output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim_end_matches('\n').to_string())
}

pub fn set(name: &str, secret: &str) -> Result<()> {
    if !cfg!(target_os = "macos") {
        let mut map = read_file();
        map.insert(name.into(), secret.into());
        return write_file(&map);
    }
    // Through standard input: arguments of a running program can be seen by others.
    let mut child = Command::new("security").arg("-i").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn()?;
    let quote = |t: &str| format!("\"{}\"", t.replace('\\', "\\\\").replace('"', "\\\""));
    writeln!(child.stdin.take().context("no input")?, "add-generic-password -U -s {} -a {} -w {}", quote(SERVICE), quote(name), quote(secret))?;
    let output = child.wait_with_output()?;
    if !output.status.success() || !output.stderr.is_empty() {
        bail!("the Keychain refused: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(())
}

pub fn remove(name: &str) {
    if cfg!(target_os = "macos") {
        let _ = Command::new("security").args(["delete-generic-password", "-s", SERVICE, "-a", name]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    } else {
        let mut map = read_file();
        map.remove(name);
        let _ = write_file(&map);
    }
}
