//! New versions of Phoenix itself, from its GitHub releases.
//!
//! Asking is one anonymous request that says nothing about the user. While the repository is private only
//! people signed in with GitHub's own `gh` tool can see releases, so that is tried second. Nothing is
//! downloaded until the user says so. What is downloaded must match the checksum GitHub publishes, carry a
//! whole signature and say the right version before it takes the place of the running app.
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

const REPOSITORY: &str = "mehditeymorian/phoenix";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: String,
    pub notes: String,
    pub page: String,
    asset: String,
    address: String,
    sha256: String,
    /// Only `gh` could see it.
    private: bool,
}

fn output(command: &mut Command, what: &str) -> Result<String> {
    let out = command.output().with_context(|| format!("{what} is not installed"))?;
    ensure!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr).trim().lines().last().unwrap_or("failed"));
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn read(text: &str, private: bool) -> Result<Release> {
    let value: Value = serde_json::from_str(text).context("GitHub's answer")?;
    let text = |v: &Value, key: &str| v[key].as_str().unwrap_or_default().to_string();
    let version = text(&value, "tag_name").trim_start_matches('v').to_string();
    ensure!(!version.is_empty(), "there is no release yet");
    let assets = value["assets"].as_array().cloned().unwrap_or_default();
    let asset = assets.iter().find(|a| text(a, "name").ends_with("macos-arm64.zip")).cloned().unwrap_or_default();
    Ok(Release {
        version,
        notes: text(&value, "body"),
        page: text(&value, "html_url"),
        asset: text(&asset, "name"),
        address: text(&asset, "browser_download_url"),
        sha256: text(&asset, "digest").trim_start_matches("sha256:").to_string(),
        private,
    })
}

/// The newest release, whether or not it is newer than this one.
pub fn latest() -> Result<Release> {
    let own = std::env::var("PHOENIX_UPDATES").ok();
    let address = own.clone().unwrap_or_else(|| format!("https://api.github.com/repos/{REPOSITORY}/releases/latest"));
    let answer = output(Command::new("curl").args(["-sSfL", "--max-time", "15", "-H", "Accept: application/vnd.github+json", "--", &address]), "curl");
    match answer {
        Ok(text) => read(&text, false),
        Err(error) if own.is_none() && error.to_string().contains("404") => {
            let Some(gh) = crate::paths::which("gh") else {
                bail!("Phoenix's repository is private, so updates can only be seen with GitHub's gh tool");
            };
            let text = output(Command::new(gh).args(["api", &format!("repos/{REPOSITORY}/releases/latest")]), "gh").context("Phoenix's repository is private, and gh could not read it")?;
            read(&text, true)
        }
        Err(error) => Err(error),
    }
}

pub fn is_newer(release: &Release) -> bool {
    crate::tools::is_newer(&release.version, VERSION)
}

fn stamp() -> PathBuf {
    crate::paths::cache_dir().join("update-check")
}

/// Whether a day has passed since the last look.
pub fn is_due() -> bool {
    let age = std::fs::metadata(stamp()).and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok());
    age.is_none_or(|a| a > Duration::from_secs(24 * 3600))
}

pub fn checked() {
    let _ = std::fs::create_dir_all(crate::paths::cache_dir());
    let _ = std::fs::write(stamp(), "");
}

/// The app this program runs from, if it is one that can be replaced.
pub fn bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let app = exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app"))?;
    // A read-only copy: opened from the disk image, or moved aside by macOS on the first launch.
    let outside = !app.starts_with("/Volumes") && !app.components().any(|c| c.as_os_str() == "AppTranslocation");
    outside.then(|| app.to_path_buf())
}

/// Downloads and checks a release, then puts it in the place of `app`. Files fetched this way carry no
/// quarantine mark, so macOS opens the new version without asking again.
pub fn install(release: &Release, app: &Path) -> Result<()> {
    ensure!(!release.asset.is_empty(), "this release has no Mac app");
    ensure!(release.sha256.len() == 64, "this release has no checksum");
    let work = crate::paths::cache_dir().join("update");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work)?;
    let zip = work.join(&release.asset);
    if release.private {
        let gh = crate::paths::which("gh").context("gh is not installed")?;
        output(Command::new(gh).args(["release", "download", &format!("v{}", release.version), "--repo", REPOSITORY, "--pattern", &release.asset, "--dir"]).arg(&work), "gh")?;
    } else {
        output(Command::new("curl").args(["-sSfL", "--max-time", "900", "-o"]).arg(&zip).arg("--").arg(&release.address), "curl")?;
    }
    let sum = output(Command::new("shasum").args(["-a", "256"]).arg(&zip), "shasum")?;
    ensure!(sum.split_whitespace().next() == Some(release.sha256.as_str()), "the download is damaged: its checksum is wrong");
    output(Command::new("ditto").args(["-x", "-k"]).arg(&zip).arg(&work), "ditto")?;
    let new = work.join("Phoenix.app");
    output(Command::new("codesign").args(["--verify", "--deep", "--strict"]).arg(&new), "codesign")?;
    let said = output(Command::new(new.join("Contents/MacOS/phoenix")).arg("--version"), "the new version")?;
    ensure!(said.trim() == format!("phoenix {}", release.version), "the download is {}", said.trim());
    swap(&new, app)?;
    let _ = std::fs::remove_dir_all(&work);
    Ok(())
}

/// Puts `new` where `app` is. If that fails half way, the old one goes back.
fn swap(new: &Path, app: &Path) -> Result<()> {
    let parent = app.parent().context("no folder")?;
    let name = app.file_name().unwrap_or_default().to_string_lossy().to_string();
    let (fresh, old) = (parent.join(format!(".{name}.new")), parent.join(format!(".{name}.old")));
    for left in [&fresh, &old] {
        let _ = std::fs::remove_dir_all(left);
    }
    // Copied beside it first: the cache can be on another disk, where a move is not one step.
    if std::fs::rename(new, &fresh).is_err() {
        output(Command::new("cp").arg("-R").arg(new).arg(&fresh), "cp").with_context(|| format!("cannot write to {}", parent.display()))?;
    }
    std::fs::rename(app, &old).with_context(|| format!("cannot replace {}", app.display()))?;
    if let Err(error) = std::fs::rename(&fresh, app) {
        let _ = std::fs::rename(&old, app);
        return Err(error.into());
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_release() {
        let text = r#"{"tag_name":"v9.1.0","html_url":"p","body":"- one","assets":[{"name":"Phoenix-9.1.0-macos-arm64.dmg"},{"name":"Phoenix-9.1.0-macos-arm64.zip","browser_download_url":"u","digest":"sha256:ab"}]}"#;
        let release = read(text, false).unwrap();
        assert_eq!((release.version.as_str(), release.asset.as_str(), release.sha256.as_str()), ("9.1.0", "Phoenix-9.1.0-macos-arm64.zip", "ab"));
        assert!(is_newer(&release));
        assert!(install(&release, Path::new("/nowhere/Phoenix.app")).unwrap_err().to_string().contains("no checksum"));
        assert!(read("{}", false).is_err());
    }

    #[test]
    fn the_new_app_takes_the_old_ones_place() {
        let base = std::env::temp_dir().join(format!("phoenix-test-swap-{}", std::process::id()));
        for (dir, text) in [("Applications/Phoenix.app", "old"), ("new/Phoenix.app", "new")] {
            std::fs::create_dir_all(base.join(dir)).unwrap();
            std::fs::write(base.join(dir).join("x"), text).unwrap();
        }
        let app = base.join("Applications/Phoenix.app");
        swap(&base.join("new/Phoenix.app"), &app).unwrap();
        assert_eq!(std::fs::read_to_string(app.join("x")).unwrap(), "new");
        // Nothing to put there: the app stays.
        assert!(swap(&base.join("missing"), &app).is_err());
        assert_eq!(std::fs::read_dir(base.join("Applications")).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(base);
    }
}
