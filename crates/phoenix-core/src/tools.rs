//! Language servers and debuggers that Phoenix installs for you, each version in a folder of its own.
//!
//! Three rules. Nothing is downloaded, and no registry is asked for anything, before the user says so. A tool
//! installed here never touches the user's own, and theirs is used when there is none here. The version that
//! was replaced stays, so an update that breaks something can be taken back.
use crate::pack::Tool;
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Source {
    Go,
    Npm,
    Pip,
}

/// Something a registry offers: `go:golang.org/x/tools/gopls`, `go:github.com/go-delve/delve#cmd/dlv`,
/// `npm:pyright` or `pip:debugpy`.
#[derive(Debug, Clone, PartialEq)]
pub struct Package {
    /// The program it brings, which also names its folder.
    pub command: String,
    source: Source,
    name: String,
    /// Folder of the program inside a Go module.
    inside: String,
    with: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Found {
    /// Installed by Phoenix, with the version it can go back to.
    Here { version: String, before: Option<String> },
    /// The user's own.
    Theirs(PathBuf),
    Missing,
}

/// What an install will do, to show before doing it.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub command: String,
    pub version: String,
    pub script: String,
    pub folder: PathBuf,
    /// Where it is downloaded from.
    pub host: &'static str,
}

fn folder(command: &str) -> PathBuf {
    crate::paths::tools_dir().join(command)
}

fn link(command: &str) -> PathBuf {
    crate::paths::tools_dir().join("bin").join(command)
}

pub fn find(command: &str) -> Found {
    if let Some(version) = current(command) {
        let before = versions_here(command).into_iter().find(|v| *v != version);
        return Found::Here { version, before };
    }
    crate::paths::which(command).map_or(Found::Missing, Found::Theirs)
}

fn current(command: &str) -> Option<String> {
    let target = std::fs::read_link(link(command)).ok().filter(|t| t.exists())?;
    let inside = target.strip_prefix(folder(command)).ok()?;
    Some(inside.components().next()?.as_os_str().to_string_lossy().to_string())
}

/// Complete installs, the newest first.
fn versions_here(command: &str) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(folder(command))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join("installed").exists())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    found.sort_by_key(|v| Reverse(order(v)));
    found
}

fn order(version: &str) -> Vec<u64> {
    version.trim_start_matches('v').split(['.', '-', '+']).map(|p| p.parse().unwrap_or(0)).collect()
}

/// Release candidates and betas are for people who ask for them by name.
fn is_stable(version: &str) -> bool {
    version.trim_start_matches('v').chars().all(|c| c.is_ascii_digit() || c == '.')
}

/// `2` is newer than `1`; the same numbers are not.
pub fn is_newer(new: &str, old: &str) -> bool {
    order(new) > order(old)
}

fn fetch(address: &str) -> Result<String> {
    let output = std::process::Command::new("curl").args(["-sSfL", "--max-time", "20", "--", address]).output().context("curl")?;
    ensure!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr).trim());
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Only what a registry can contain, since these end up in a shell script.
fn is_plain(text: &str) -> bool {
    !text.is_empty() && !text.starts_with('-') && !text.contains("..") && text.chars().all(|c| c.is_ascii_alphanumeric() || "/._-@+~".contains(c))
}

impl Package {
    pub fn of(tool: &Tool) -> Option<Self> {
        let (source, name) = tool.package.as_deref()?.split_once(':')?;
        let (name, inside) = name.split_once('#').unwrap_or((name, ""));
        let source = match source {
            "go" => Source::Go,
            "npm" => Source::Npm,
            "pip" => Source::Pip,
            _ => return None,
        };
        let parts = [&tool.command, name].into_iter().chain(tool.with.iter().map(String::as_str));
        if !parts.into_iter().all(is_plain) || !(inside.is_empty() || is_plain(inside)) || tool.command.contains('/') {
            return None;
        }
        Some(Self { command: tool.command.clone(), source, name: name.into(), inside: inside.into(), with: tool.with.clone() })
    }

    /// The Go proxy writes capitals as `!c`.
    fn escaped(&self) -> String {
        self.name.chars().flat_map(|c| if c.is_ascii_uppercase() { vec!['!', c.to_ascii_lowercase()] } else { vec![c] }).collect()
    }

    /// Asks the registry for the newest release.
    pub fn latest(&self) -> Result<String> {
        let version = match self.source {
            Source::Go => serde_json::from_str::<Value>(&fetch(&format!("https://proxy.golang.org/{}/@latest", self.escaped()))?)?["Version"].as_str().map(str::to_string),
            Source::Npm => serde_json::from_str::<Value>(&fetch(&format!("https://registry.npmjs.org/{}/latest", self.name))?)?["version"].as_str().map(str::to_string),
            Source::Pip => serde_json::from_str::<Value>(&fetch(&format!("https://pypi.org/pypi/{}/json", self.name))?)?["info"]["version"].as_str().map(str::to_string),
        };
        version.map(|v| v.trim_start_matches('v').to_string()).filter(|v| is_plain(v)).with_context(|| format!("{} has no release", self.name))
    }

    /// Every stable release, the newest first.
    pub fn releases(&self) -> Result<Vec<String>> {
        let keys = |value: &Value| value.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()).unwrap_or_default();
        let mut all: Vec<String> = match self.source {
            Source::Go => fetch(&format!("https://proxy.golang.org/{}/@v/list", self.escaped()))?.lines().map(str::to_string).collect(),
            Source::Npm => keys(&serde_json::from_str::<Value>(&fetch(&format!("https://registry.npmjs.org/{}", self.name))?)?["versions"]),
            Source::Pip => keys(&serde_json::from_str::<Value>(&fetch(&format!("https://pypi.org/pypi/{}/json", self.name))?)?["releases"]),
        };
        all.retain(|v| is_stable(v) && is_plain(v));
        all.sort_by_key(|v| Reverse(order(v)));
        Ok(all.into_iter().map(|v| v.trim_start_matches('v').to_string()).collect())
    }

    pub fn plan(&self, version: &str) -> Result<Plan> {
        ensure!(is_plain(version) && !version.contains('/'), "{version} is not a version");
        let folder = folder(&self.command).join(version);
        let dir = crate::run::shell_quote(&folder.to_string_lossy());
        let (needs, script, host) = match self.source {
            Source::Go => {
                let path = if self.inside.is_empty() { self.name.clone() } else { format!("{}/{}", self.name, self.inside) };
                ("go", format!("GOBIN={dir}/bin go install {path}@v{version}"), "proxy.golang.org")
            }
            // Scripts in packages are the usual way in for an attack, and none of these need them.
            Source::Npm => {
                let others: String = self.with.iter().map(|w| format!(" {w}")).collect();
                ("npm", format!("npm install --prefix {dir} --ignore-scripts --no-audit --no-fund {}@{version}{others}", self.name), "registry.npmjs.org")
            }
            Source::Pip => ("python3", format!("python3 -m venv {dir} && {dir}/bin/python -m pip install --disable-pip-version-check {}=={version}", self.name), "pypi.org"),
        };
        ensure!(crate::paths::which(needs).is_some(), "{} needs {needs}, which is not installed", self.command);
        Ok(Plan { command: self.command.clone(), version: version.into(), script, folder, host })
    }
}

impl Plan {
    /// Clears what an install that failed may have left.
    pub fn prepare(&self) -> Result<()> {
        if self.folder.exists() && !self.folder.join("installed").exists() {
            std::fs::remove_dir_all(&self.folder)?;
        }
        std::fs::create_dir_all(&self.folder)?;
        Ok(())
    }

    /// Takes the new version into use, and drops all others but the one it replaces.
    pub fn finish(&self) -> Result<()> {
        let before = current(&self.command);
        ensure!(program(&self.folder, &self.command).is_some(), "the install finished but brought no {}", self.command);
        std::fs::write(self.folder.join("installed"), "")?;
        select(&self.command, &self.version)?;
        for old in versions_here(&self.command) {
            if old != self.version && Some(&old) != before.as_ref() {
                let _ = std::fs::remove_dir_all(folder(&self.command).join(old));
            }
        }
        Ok(())
    }
}

fn program(folder: &std::path::Path, command: &str) -> Option<PathBuf> {
    [folder.join("bin").join(command), folder.join("node_modules/.bin").join(command)].into_iter().find(|p| p.exists())
}

/// Switches to a version that is already here.
pub fn select(command: &str, version: &str) -> Result<()> {
    let Some(target) = program(&folder(command).join(version), command) else { bail!("{command} {version} is not installed") };
    let link = link(command);
    std::fs::create_dir_all(link.parent().unwrap())?;
    let fresh = link.with_extension("new");
    let _ = std::fs::remove_file(&fresh);
    std::os::unix::fs::symlink(target, &fresh)?;
    std::fs::rename(fresh, link)?;
    Ok(())
}

pub fn remove(command: &str) -> Result<()> {
    ensure!(is_plain(command) && !command.contains('/'), "{command}");
    let _ = std::fs::remove_file(link(command));
    if folder(command).exists() {
        std::fs::remove_dir_all(folder(command))?;
    }
    Ok(())
}

/// The newest releases seen at the last check, by command.
pub fn known_releases() -> BTreeMap<String, String> {
    let text = std::fs::read_to_string(crate::paths::tools_dir().join("latest.json")).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}

/// Asks the registries about the tools installed here. Gives what could not be asked.
pub fn check(packages: &[Package]) -> Vec<String> {
    let mut known = known_releases();
    let answers: Vec<(String, Result<String>)> = std::thread::scope(|scope| {
        let asked: Vec<_> = packages.iter().map(|p| (p.command.clone(), scope.spawn(|| p.latest()))).collect();
        asked.into_iter().map(|(command, a)| (command, a.join().unwrap_or_else(|_| bail!("failed")))).collect()
    });
    let mut problems = Vec::new();
    for (command, answer) in answers {
        match answer {
            Ok(version) => { known.insert(command, version); }
            Err(error) => problems.push(format!("{command}: {error:#}")),
        }
    }
    let dir = crate::paths::tools_dir();
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join("latest.json"), serde_json::to_string(&known).unwrap_or_default());
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(command: &str, package: &str) -> Tool {
        toml::from_str(&format!("command = \"{command}\"\npackage = \"{package}\"")).unwrap()
    }

    #[test]
    fn plans_say_exactly_what_will_run() {
        let dlv = Package::of(&tool("dlv", "go:github.com/go-delve/delve#cmd/dlv")).unwrap();
        assert_eq!(dlv.escaped(), "github.com/go-delve/delve");
        if let Ok(plan) = dlv.plan("1.26.0") {
            assert!(plan.script.ends_with("go install github.com/go-delve/delve/cmd/dlv@v1.26.0"), "{}", plan.script);
        }
        // Nothing from a pack or a registry reaches the shell unless it is a plain name.
        assert!(Package::of(&tool("x", "npm:a; rm -rf ~")).is_none());
        assert!(Package::of(&tool("../x", "npm:a")).is_none());
        assert!(dlv.plan("1.0 && true").is_err());
        assert!(dlv.plan("../../bin").is_err());
    }

    #[test]
    fn versions_compare_by_number() {
        assert!(is_newer("0.10.0", "0.9.3") && is_newer("1.1.414", "1.1.99") && !is_newer("v1.2.0", "1.2.0"));
        assert!(is_stable("v1.26.0") && !is_stable("1.8.0rc1") && !is_stable("v0.21.0-pre.1"));
    }

    #[test]
    fn keeps_the_version_it_replaces() {
        let command = format!("phoenix-test-{}", std::process::id());
        assert_eq!(find(&command), Found::Missing);
        for version in ["1.0.0", "1.1.0", "1.10.0"] {
            let plan = Plan { command: command.clone(), version: version.into(), script: String::new(), folder: folder(&command).join(version), host: "" };
            plan.prepare().unwrap();
            assert!(plan.finish().is_err());
            std::fs::create_dir_all(plan.folder.join("bin")).unwrap();
            std::fs::write(plan.folder.join("bin").join(&command), "").unwrap();
            plan.finish().unwrap();
        }
        assert_eq!(find(&command), Found::Here { version: "1.10.0".into(), before: Some("1.1.0".into()) });
        assert_eq!(crate::paths::which(&command).unwrap(), link(&command));
        select(&command, "1.1.0").unwrap();
        assert_eq!(find(&command), Found::Here { version: "1.1.0".into(), before: Some("1.10.0".into()) });
        remove(&command).unwrap();
        assert_eq!(find(&command), Found::Missing);
    }
}
