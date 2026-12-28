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

/// Fills `{file}`, `{dir}`, `{name}`, `{rel_dir}`, `{stem}`, `{root}` and `{tmp}`.
pub fn fill(template: &str, root: &Path, file: Option<&Path>, name: &str, quote: bool) -> String {
    let quoted = |text: &str| if quote { shell_quote(text) } else { text.to_string() };
    let dir = file.and_then(Path::parent).unwrap_or(root);
    let relative = dir.strip_prefix(root).unwrap_or(dir).to_string_lossy().to_string();
    let relative = if relative.is_empty() { ".".to_string() } else { format!("./{relative}") };
    let path = file.map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
    let stem = file.and_then(|f| f.file_stem()).map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    template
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
    fn quotes_paths_and_strips_names() {
        let root = Path::new("/p");
        let file = Path::new("/p/my app/main.go");
        assert_eq!(fill("go run {rel_dir}", root, Some(file), "", true), "go run './my app'");
        assert_eq!(fill("go test -run '^{name}$'", root, Some(file), "Test'; rm -rf", true), "go test -run '^Test rm -rf$'");
    }
}
