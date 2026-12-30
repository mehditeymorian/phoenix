//! New versions of Phoenix itself, from its GitHub releases.
//!
//! Asking is one anonymous request that says nothing about the user. Nothing is downloaded until the user says so.
//! What is downloaded must match the checksum GitHub publishes, carry a whole signature, come from the same
//! developer when this copy is signed by one, and say the right version before it takes the place of the running app.
use crate::progress::Progress;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

const REPOSITORY: &str = "mehditeymorian/phoenix";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Release {
    pub version: String,
    pub notes: String,
    pub page: String,
    /// Of the download, in bytes. 0 when GitHub did not say.
    pub size: u64,
    asset: String,
    address: String,
    sha256: String,
}

fn output(command: &mut Command, what: &str) -> Result<String> {
    let out = command.output().with_context(|| format!("{what} is not installed"))?;
    ensure!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr).trim().lines().last().unwrap_or("failed"));
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn read(text: &str) -> Result<Release> {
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
        size: asset["size"].as_u64().unwrap_or(0),
        asset: text(&asset, "name"),
        address: text(&asset, "browser_download_url"),
        sha256: text(&asset, "digest").trim_start_matches("sha256:").to_string(),
    })
}

/// The newest release, whether or not it is newer than this one.
pub fn latest() -> Result<Release> {
    let address = std::env::var("PHOENIX_UPDATES").unwrap_or_else(|_| format!("https://api.github.com/repos/{REPOSITORY}/releases/latest"));
    read(&output(Command::new("curl").args(["-sSfL", "--max-time", "15", "-H", "Accept: application/vnd.github+json", "--", &address]), "curl").context("GitHub could not be asked for the newest version")?)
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

/// Megabytes the way Finder counts them.
pub fn megabytes(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / 1e6)
}

/// Lets curl work and looks at how much is there, because curl's own progress is drawn for people.
fn download(release: &Release, to: &Path, progress: &Progress) -> Result<()> {
    let mut child = Command::new("curl")
        .args(["-sSfL", "--max-time", "900", "-o"])
        .arg(to)
        .arg("--")
        .arg(&release.address)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("curl is not installed")?;
    while child.try_wait()?.is_none() {
        let there = std::fs::metadata(to).map_or(0, |m| m.len());
        match release.size {
            0 => progress.say(&format!("{} MB", megabytes(there)), None),
            all => progress.say(&format!("{} of {} MB", megabytes(there), megabytes(all)), Some((there as f32 / all as f32).min(1.))),
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let out = child.wait_with_output()?;
    ensure!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr).trim().lines().last().unwrap_or("the download failed"));
    Ok(())
}

/// The Apple developer team in what `codesign -dv` says. None for a copy that no developer signed.
fn team(said: &str) -> Option<&str> {
    said.lines().find_map(|l| l.strip_prefix("TeamIdentifier=")).filter(|t| !t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric()))
}

/// Its files are whole. When `app`, the copy that runs, is signed by a developer, this must be from the same one.
fn check_signature(new: &Path, app: &Path) -> Result<()> {
    output(Command::new("codesign").args(["--verify", "--deep", "--strict"]).arg(new), "codesign")?;
    // It describes a signature on the error channel.
    let own = Command::new("codesign").args(["-dv", "--verbose=2"]).arg(app).output().context("codesign is not installed")?;
    if let Some(team) = team(&String::from_utf8_lossy(&own.stderr)) {
        let same = format!("=anchor apple generic and certificate leaf[subject.OU] = \"{team}\"");
        output(Command::new("codesign").args(["--verify", "-R", &same]).arg(new), "codesign").context("the download is not signed by the developer of this copy")?;
    }
    Ok(())
}

/// Downloads and checks a release, then puts it in the place of `app`. Files fetched this way carry no
/// quarantine mark, so macOS opens the new version without asking again.
pub fn install(release: &Release, app: &Path, progress: &Progress) -> Result<()> {
    ensure!(!release.asset.is_empty(), "this release has no Mac app");
    ensure!(release.sha256.len() == 64, "this release has no checksum");
    let work = crate::paths::cache_dir().join("update");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work)?;
    let zip = work.join(&release.asset);
    download(release, &zip, progress)?;
    progress.say("Checking it", None);
    let sum = output(Command::new("shasum").args(["-a", "256"]).arg(&zip), "shasum")?;
    ensure!(sum.split_whitespace().next() == Some(release.sha256.as_str()), "the download is damaged: its checksum is wrong");
    output(Command::new("ditto").args(["-x", "-k"]).arg(&zip).arg(&work), "ditto")?;
    let new = work.join("Phoenix.app");
    check_signature(&new, app)?;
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
        let text = r#"{"tag_name":"v9.1.0","html_url":"p","body":"- one","assets":[{"name":"Phoenix-9.1.0-macos-arm64.dmg"},{"name":"Phoenix-9.1.0-macos-arm64.zip","browser_download_url":"u","size":17400000,"digest":"sha256:ab"}]}"#;
        let release = read(text).unwrap();
        assert_eq!((release.version.as_str(), release.asset.as_str(), release.sha256.as_str()), ("9.1.0", "Phoenix-9.1.0-macos-arm64.zip", "ab"));
        assert!(is_newer(&release));
        assert_eq!(megabytes(release.size), "17.4");
        assert!(install(&release, Path::new("/nowhere/Phoenix.app"), &Progress::default()).unwrap_err().to_string().contains("no checksum"));
        assert!(read("{}").is_err());
    }

    #[test]
    fn knows_who_signed_a_copy() {
        assert_eq!(team("Identifier=dev.phoenix-ide.Phoenix\nTeamIdentifier=AB12CD34EF\nSealed Resources"), Some("AB12CD34EF"));
        assert_eq!(team("Signature=adhoc\nTeamIdentifier=not set\n"), None);
        assert_eq!(team(""), None);
    }

    #[test]
    fn a_download_tells_how_far_it_is() {
        let base = std::env::temp_dir().join(format!("phoenix-test-download-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("from"), vec![7u8; 100_000]).unwrap();
        let mut release = read(r#"{"tag_name":"v9.1.0"}"#).unwrap();
        (release.size, release.address) = (100_000, format!("file://{}", base.join("from").display()));
        let progress = Progress::default();
        download(&release, &base.join("to"), &progress).unwrap();
        assert_eq!(std::fs::read(base.join("to")).unwrap().len(), 100_000);
        assert!(progress.told().detail.ends_with("of 0.1 MB"), "{:?}", progress.told());
        release.address = format!("file://{}", base.join("missing").display());
        assert!(download(&release, &base.join("to"), &progress).is_err());
        let _ = std::fs::remove_dir_all(base);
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
