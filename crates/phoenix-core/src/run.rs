//! Run configurations. Packs say how a language runs things; nothing here knows any language.
use crate::index::Index;
use crate::pack::{Manifest, Registry};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub name: String,
    pub kind: String,
    /// Shell command, with placeholders filled in.
    pub command: String,
    pub cwd: PathBuf,
    pub pack: String,
    /// What the debugger needs to start the same thing.
    pub file: Option<PathBuf>,
    pub symbol: String,
}

/// The command that runs a configuration under its language's profiler, leaving files in `out`.
pub fn profile_command(manifest: &Manifest, config: &Config, out: &Path) -> Option<String> {
    let template = manifest.profile.get(&config.kind)?;
    let pack = crate::paths::packs_dir().join(&manifest.id);
    Some(fill(&with_places(template, &pack, out), &config.cwd, config.file.as_deref(), &config.symbol, true))
}

pub fn coverage_command(manifest: &Manifest, root: &Path, out: &Path) -> Option<String> {
    let pack = crate::paths::packs_dir().join(&manifest.id);
    Some(fill(&with_places(&manifest.coverage.as_ref()?.command, &pack, out), root, None, "", true))
}

fn with_places(template: &str, pack: &Path, out: &Path) -> String {
    template.replace("{pack}", &shell_quote(&pack.to_string_lossy())).replace("{out}", &shell_quote(&out.to_string_lossy()))
}

/// How often each line ran, by file as the report names it. Lines that cannot run are not listed.
pub fn read_coverage(folder: &Path) -> std::collections::BTreeMap<String, std::collections::BTreeMap<u32, u64>> {
    let mut out: std::collections::BTreeMap<String, std::collections::BTreeMap<u32, u64>> = Default::default();
    // Go: `module/file.go:10.2,12.16 3 1`.
    for line in std::fs::read_to_string(folder.join("cover.out")).unwrap_or_default().lines().skip(1) {
        let parse = || {
            let (file, rest) = line.rsplit_once(':')?;
            let mut parts = rest.split([',', ' ', '.']);
            let (from, _, to, _, _, count) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?, parts.next()?, parts.next()?);
            Some((file.to_string(), from.parse::<u32>().ok()?, to.parse::<u32>().ok()?, count.parse::<u64>().ok()?))
        };
        let Some((file, from, to, count)) = parse() else { continue };
        let lines = out.entry(file).or_default();
        (from..=to).for_each(|l| { let c = lines.entry(l - 1).or_default(); *c = (*c).max(count); });
    }
    let mut file = String::new();
    for line in std::fs::read_to_string(folder.join("lcov.info")).unwrap_or_default().lines() {
        if let Some(name) = line.strip_prefix("SF:") {
            file = name.to_string();
        } else if let Some((at, count)) = line.strip_prefix("DA:").and_then(|d| d.split_once(',')) {
            if let (Ok(at), Ok(count)) = (at.parse::<u32>(), count.split(',').next().unwrap_or("0").parse::<u64>()) {
                out.entry(file.clone()).or_default().insert(at.saturating_sub(1), count);
            }
        }
    }
    out
}

/// The project's own Python, so nobody has to choose an interpreter: the nearest virtual environment from the
/// file's folder up to the project's.
pub fn python(root: &Path, file: Option<&Path>) -> Option<PathBuf> {
    let from = file.and_then(Path::parent).filter(|d| d.starts_with(root)).unwrap_or(root);
    from.ancestors().take_while(|d| d.starts_with(root)).flat_map(|d| [".venv", "venv", "env"].map(|v| d.join(v).join("bin/python"))).find(|p| p.exists())
}

/// Server settings with `{python}` filled in, or left out when the project has no environment of its own.
pub fn settings(value: serde_json::Value, root: &Path) -> serde_json::Value {
    use serde_json::Value;
    match value {
        Value::Object(map) => {
            let keep = map.into_iter().filter_map(|(k, v)| match v.as_str() {
                Some("{python}") => python(root, None).map(|p| (k, Value::String(p.to_string_lossy().into_owned()))),
                _ => Some((k, settings(v, root))),
            });
            Value::Object(keep.collect())
        }
        other => other,
    }
}

/// Fills `{python}`, `{file}`, `{dir}`, `{name}`, `{rel_dir}`, `{stem}`, `{root}` and `{tmp}`.
pub fn fill(template: &str, root: &Path, file: Option<&Path>, name: &str, quote: bool) -> String {
    let quoted = |text: &str| if quote { shell_quote(text) } else { text.to_string() };
    let dir = file.and_then(Path::parent).unwrap_or(root);
    let relative = dir.strip_prefix(root).unwrap_or(dir).to_string_lossy().to_string();
    let relative = if relative.is_empty() { ".".to_string() } else { format!("./{relative}") };
    let path = file.map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
    let stem = file.and_then(|f| f.file_stem()).map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let python = if template.contains("{python}") { python(root, file) } else { None };
    template
        .replace("{python}", &python.map_or("python3".into(), |p| quoted(&p.to_string_lossy())))
        .replace("{file}", &quoted(&path))
        .replace("{dir}", &quoted(&dir.to_string_lossy()))
        .replace("{rel_dir}", &quoted(&relative))
        .replace("{stem}", &quoted(&stem))
        .replace("{root}", &quoted(&root.to_string_lossy()))
        .replace("{tmp}", &quoted(std::env::temp_dir().to_string_lossy().trim_end_matches('/')))
        .replace("{name}", &if quote { name.replace(['\'', '"', '`', '$', ';', '\\'], "") } else { name.to_string() })
}

pub fn shell_quote(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+:=@%".contains(c);
    if !text.is_empty() && text.chars().all(plain) { text.to_string() } else { format!("'{}'", text.replace('\'', r"'\''")) }
}

pub fn for_symbol(manifest: &Manifest, kind: &str, root: &Path, file: &Path, name: &str) -> Option<Config> {
    let template = manifest.run.iter().find(|r| r.kind == kind)?;
    let dir_name = file.parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let label = template
        .label
        .replace("{name}", name)
        .replace("{file_name}", &file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())
        .replace("{dir_name}", &dir_name);
    Some(Config {
        name: label,
        kind: kind.to_string(),
        command: fill(&template.command, root, Some(file), name, true),
        cwd: root.to_path_buf(),
        pack: manifest.id.clone(),
        file: Some(file.to_path_buf()),
        symbol: name.to_string(),
    })
}

/// What a project can run, from its index and task files. No configuration needed.
pub fn discover(index: &Index, packs: &Arc<Registry>) -> Vec<Config> {
    let mut configs: Vec<Config> = Vec::new();
    let root = &index.root;
    let mains = index.declarations("main");
    for hit in mains.iter().filter(|h| h.kind == crate::syntax::SymbolKind::Function && h.container.is_empty()) {
        let path = root.join(&hit.path);
        let Some(pack) = packs.load_for_path(&path) else { continue };
        // The query decides whether this `main` is really an entry point.
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let Some(tree) = crate::syntax::parse(&pack, &text, None) else { continue };
        for runnable in crate::syntax::runnables(&pack, &tree, &text).iter().filter(|r| r.kind == "main") {
            configs.extend(for_symbol(&pack.manifest, "main", root, &path, &runnable.name));
        }
        if configs.len() >= 40 {
            break;
        }
    }
    for manifest in packs.installed() {
        for source in &manifest.tasks {
            let file = root.join(&source.file);
            let Ok(text) = std::fs::read_to_string(&file) else { continue };
            for name in task_names(source, &text).into_iter().take(60) {
                configs.push(Config {
                    name: source.label.replace("{name}", &name),
                    kind: "task".into(),
                    command: fill(&source.command, root, Some(&file), &name, true),
                    cwd: root.clone(),
                    pack: manifest.id.clone(),
                    file: None,
                    symbol: name,
                });
            }
        }
    }
    configs.dedup_by(|a, b| a.command == b.command);
    configs
}

fn task_names(source: &crate::pack::TaskSource, text: &str) -> Vec<String> {
    if let Some(pattern) = &source.pattern {
        let Ok(regex) = regex::RegexBuilder::new(pattern).multi_line(true).build() else { return Vec::new() };
        let mut names: Vec<String> = regex.captures_iter(text).filter_map(|c| Some(c.get(1)?.as_str().to_string())).collect();
        names.dedup();
        return names;
    }
    let Some(keys) = &source.keys else { return Vec::new() };
    let value: serde_json::Value = if source.file.ends_with(".json") {
        serde_json::from_str(text).unwrap_or_default()
    } else {
        toml::from_str::<toml::Value>(text).ok().and_then(|v| serde_json::to_value(v).ok()).unwrap_or_default()
    };
    let table = keys.split('.').fold(&value, |value, key| &value[key]);
    table.as_object().map(|map| map.keys().cloned().collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_environment_nearest_to_the_file() {
        let root = std::env::temp_dir().join(format!("phoenix-test-venv-{}", std::process::id()));
        let service = root.join("services/api/app/main.py");
        assert_eq!(settings(serde_json::json!({"python": {"pythonPath": "{python}", "x": 1}}), &root), serde_json::json!({"python": {"x": 1}}));
        for dir in [".venv/bin", "services/api/.venv/bin", "services/api/app"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(root.join(".venv/bin/python"), "").unwrap();
        std::fs::write(root.join("services/api/.venv/bin/python"), "").unwrap();
        assert_eq!(python(&root, Some(&service)), Some(root.join("services/api/.venv/bin/python")));
        assert_eq!(python(&root, Some(&root.join("tools/x.py"))), Some(root.join(".venv/bin/python")));
        assert_eq!(python(&root, None), Some(root.join(".venv/bin/python")));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn quotes_paths_and_strips_names() {
        let root = Path::new("/p");
        let file = Path::new("/p/my app/main.go");
        assert_eq!(fill("{python} {file}", Path::new("/nowhere"), Some(Path::new("/nowhere/a b.py")), "", true), "python3 '/nowhere/a b.py'");
        assert_eq!(fill("go run {rel_dir}", root, Some(file), "", true), "go run './my app'");
        assert_eq!(fill("go test -run '^{name}$'", root, Some(file), "Test'; rm -rf", true), "go test -run '^Test rm -rf$'");
    }
}
