//! Language packs. The app itself knows no languages: a pack is a folder with a manifest, a compiled
//! tree-sitter grammar and a few queries, and it is only loaded when a file needs it.
use anyhow::{Context, Result, bail};
use parking_lot::{Mutex, RwLock};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tree_sitter::{Language, Query};

#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    /// Grammar function suffix: `go` loads `tree_sitter_go`.
    pub grammar: String,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub filenames: Vec<String>,
    /// Two letters and a colour for the file badge.
    #[serde(default)]
    pub badge: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub line_comment: Option<String>,
    #[serde(default)]
    pub block_comment: Option<(String, String)>,
    #[serde(default = "default_indent")]
    pub indent: usize,
    #[serde(default)]
    pub hard_tabs: bool,
    /// Same id the language server expects, when it differs from `id`.
    #[serde(default)]
    pub language_id: Option<String>,
    #[serde(default)]
    pub server: Option<Tool>,
    #[serde(default)]
    pub debugger: Option<Debugger>,
    #[serde(default)]
    pub run: Vec<RunTemplate>,
    /// Commands by run kind that leave profiles in `{out}`.
    #[serde(default)]
    pub profile: HashMap<String, String>,
    #[serde(default)]
    pub coverage: Option<Coverage>,
    /// Finds run configurations without opening a file, for example a `package.json` script list.
    #[serde(default)]
    pub tasks: Vec<TaskSource>,
    /// How far its grammar can be trusted to find mistakes: `full`, `brackets` or `off`.
    #[serde(default = "full")]
    pub syntax: String,
    /// The language's own parser, asked when the grammar suspects a mistake. It has the last word.
    #[serde(default)]
    pub confirm: Option<Confirm>,
    /// Languages this pack shares a server with (TypeScript serves JavaScript).
    #[serde(default)]
    pub server_of: Option<String>,
}

fn full() -> String {
    "full".into()
}

fn default_indent() -> usize {
    4
}

/// A program that reads a file from its input and only parses it.
#[derive(Debug, Clone, Deserialize)]
pub struct Confirm {
    pub command: Vec<String>,
    /// Finds `line`, `message` and perhaps `column` in what it says.
    pub pattern: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Tool {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Shell command that installs it. Shown to the user, run only when they ask.
    #[serde(default)]
    pub install: Option<String>,
    /// Where Phoenix can get it, such as `go:golang.org/x/tools/gopls`. See `tools`.
    #[serde(default)]
    pub package: Option<String>,
    /// Other packages it needs beside it.
    #[serde(default)]
    pub with: Vec<String>,
    #[serde(default)]
    pub roots: Vec<String>,
    #[serde(default)]
    pub settings: Option<toml::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Debugger {
    #[serde(flatten)]
    pub tool: Tool,
    /// `tcp` adapters are told a port through `{port}`; others talk over stdio.
    #[serde(default)]
    pub transport: String,
    /// Launch arguments by run kind (`main`, `test`), with the same placeholders as run templates.
    #[serde(default)]
    pub launch: HashMap<String, toml::Value>,
    /// Arguments for joining a running program, given as `{pid}`.
    #[serde(default)]
    pub attach: Option<toml::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Coverage {
    /// Leaves `cover.out` in Go's format, or `lcov.info`, in `{out}`.
    pub command: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RunTemplate {
    /// Matches a `#set! kind` in runnables.scm.
    pub kind: String,
    pub label: String,
    pub command: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TaskSource {
    pub file: String,
    /// Dotted path to a JSON or TOML table whose keys are task names, or a regex with one group.
    #[serde(default)]
    pub keys: Option<String>,
    #[serde(default)]
    pub pattern: Option<String>,
    pub label: String,
    pub command: String,
}

/// A pack whose grammar and queries are loaded.
pub struct Loaded {
    pub manifest: Arc<Manifest>,
    pub language: Language,
    pub highlights: Query,
    /// Style per highlight capture index.
    pub styles: Vec<Option<Style>>,
    pub symbols: Option<Query>,
    pub runnables: Option<Query>,
    pub keywords: std::sync::OnceLock<Vec<String>>,
    // The language's code lives in this library, so it is dropped last.
    _library: Option<libloading::Library>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Style {
    Keyword,
    String,
    Escape,
    Number,
    Constant,
    Comment,
    DocComment,
    Function,
    FunctionCall,
    Type,
    Field,
    Parameter,
    Variable,
    Builtin,
    Operator,
    Punctuation,
    Tag,
    Attribute,
    Label,
    Module,
    Heading,
    Link,
    Emphasis,
    Strong,
}

impl Style {
    /// In declaration order, as theme files spell them.
    pub const NAMES: [&str; 24] = [
        "keyword", "string", "escape", "number", "constant", "comment", "doc_comment", "function", "function_call", "type", "field", "parameter",
        "variable", "builtin", "operator", "punctuation", "tag", "attribute", "label", "module", "heading", "link", "emphasis", "strong",
    ];

    pub fn named(name: &str) -> Option<Style> {
        use Style::*;
        const ALL: [Style; 24] = [Keyword, String, Escape, Number, Constant, Comment, DocComment, Function, FunctionCall, Type, Field, Parameter, Variable, Builtin, Operator, Punctuation, Tag, Attribute, Label, Module, Heading, Link, Emphasis, Strong];
        Self::NAMES.iter().position(|n| *n == name).map(|i| ALL[i])
    }

    fn from_capture(name: &str) -> Option<Style> {
        use Style::*;
        Some(match name {
            "function.call" | "function.method.call" | "method.call" => FunctionCall,
            "comment.documentation" | "comment.doc" => DocComment,
            "string.escape" | "escape" | "string.special" | "string.regex" | "string.regexp" => Escape,
            "variable.parameter" | "parameter" => Parameter,
            "variable.builtin" | "function.builtin" | "type.builtin" | "constant.builtin" | "function.macro" => Builtin,
            "variable.member" | "property" | "field" | "property.definition" => Field,
            "text.title" | "markup.heading" => Heading,
            "text.uri" | "text.reference" | "markup.link" => Link,
            "text.emphasis" | "markup.italic" => Emphasis,
            "text.strong" | "markup.bold" => Strong,
            "text.literal" | "markup.raw" => String,
            _ => match name.split('.').next().unwrap_or(name) {
                "keyword" | "conditional" | "repeat" | "include" | "storageclass" | "exception" => Keyword,
                "string" | "character" => String,
                "number" | "float" => Number,
                "constant" | "boolean" => Constant,
                "comment" => Comment,
                "function" | "method" | "constructor" => Function,
                "type" => Type,
                "variable" => Variable,
                "operator" => Operator,
                "punctuation" | "delimiter" => Punctuation,
                "tag" => Tag,
                "attribute" => Attribute,
                "label" => Label,
                "module" | "namespace" => Module,
                _ => return None,
            },
        })
    }
}

enum Slot {
    Ready(Arc<Loaded>),
    Failed,
}

/// Which version of a language an index was made with.
#[derive(Debug, Clone, PartialEq)]
pub struct Stamp {
    pub name: String,
    pub hash: u64,
    /// `.go` for an extension, `go.mod` for a whole name.
    pub files: Vec<String>,
}

impl Stamp {
    pub fn covers(&self, path: &str) -> bool {
        let name = path.rsplit('/').next().unwrap_or(path);
        let extension = name.rsplit_once('.').map(|(_, e)| format!(".{}", e.to_lowercase()));
        self.files.iter().any(|f| f == name || Some(f) == extension.as_ref())
    }
}

/// Every pack that is installed. Reading manifests is cheap; grammars load on first use.
pub struct Registry {
    dir: PathBuf,
    packs: RwLock<Vec<(Arc<Manifest>, PathBuf)>>,
    loaded: Mutex<HashMap<String, Slot>>,
}

impl Registry {
    pub fn open() -> Arc<Self> {
        Self::at(crate::paths::packs_dir())
    }

    /// Installed packs and all others the app carries, for looking at files without adding languages first.
    pub fn everything() -> Arc<Self> {
        let registry = Self::open();
        let missing: Vec<_> = catalog().into_iter().filter(|(m, _)| !registry.is_installed(&m.id)).collect();
        registry.packs.write().extend(missing);
        registry
    }

    pub fn at(dir: PathBuf) -> Arc<Self> {
        let registry = Arc::new(Self { dir, packs: RwLock::new(Vec::new()), loaded: Mutex::new(HashMap::new()) });
        registry.reload();
        registry
    }

    pub fn reload(&self) {
        *self.packs.write() = read_packs(&self.dir);
        self.loaded.lock().retain(|_, slot| matches!(slot, Slot::Ready(_)));
    }

    pub fn installed(&self) -> Vec<Arc<Manifest>> {
        self.packs.read().iter().map(|(m, _)| m.clone()).collect()
    }

    pub fn is_installed(&self, id: &str) -> bool {
        self.packs.read().iter().any(|(m, _)| m.id == id)
    }

    pub fn manifest(&self, id: &str) -> Option<Arc<Manifest>> {
        self.packs.read().iter().find(|(m, _)| m.id == id).map(|(m, _)| m.clone())
    }

    pub fn for_path(&self, path: &Path) -> Option<Arc<Manifest>> {
        let packs = self.packs.read();
        find_for_path(packs.iter().map(|(m, _)| m), path).cloned()
    }

    pub fn load(&self, id: &str) -> Option<Arc<Loaded>> {
        let mut loaded = self.loaded.lock();
        match loaded.get(id) {
            Some(Slot::Ready(pack)) => return Some(pack.clone()),
            Some(Slot::Failed) => return None,
            None => {}
        }
        let (manifest, dir) = self.packs.read().iter().find(|(m, _)| m.id == id).cloned()?;
        match load_pack(manifest, &dir) {
            Ok(pack) => {
                let pack = Arc::new(pack);
                loaded.insert(id.to_string(), Slot::Ready(pack.clone()));
                Some(pack)
            }
            Err(error) => {
                log::error!("language pack {id}: {error:#}");
                loaded.insert(id.to_string(), Slot::Failed);
                None
            }
        }
    }

    /// By id, name or file extension, as people write it after ``` in Markdown.
    pub fn load_named(&self, name: &str) -> Option<Arc<Loaded>> {
        let name = name.to_lowercase();
        if name.is_empty() {
            return None;
        }
        let known = self.installed().into_iter().find(|m| m.id == name || m.name.to_lowercase() == name || m.extensions.iter().any(|e| *e == name))?;
        self.load(&known.id)
    }

    pub fn load_for_path(&self, path: &Path) -> Option<Arc<Loaded>> {
        let id = self.for_path(path)?.id.clone();
        self.load(&id)
    }

    /// What the index depends on, per language that lists symbols. A language whose stamp stays the same needs
    /// no new look at its files, whatever happens to the others.
    pub fn stamps(&self) -> BTreeMap<String, Stamp> {
        let packs = self.packs.read();
        let mut out = BTreeMap::new();
        for (m, dir) in packs.iter() {
            let Ok(symbols) = std::fs::read(dir.join("symbols.scm")) else { continue };
            let grammar = std::fs::metadata(dir.join(format!("grammar.{}", std::env::consts::DLL_EXTENSION))).map_or(0, |m| m.len());
            // Not the version: a new one often changes only the server or the colours.
            let hash = symbols.iter().chain(&grammar.to_le_bytes()).fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3));
            let files = m.extensions.iter().map(|e| format!(".{}", e.to_lowercase())).chain(m.filenames.iter().cloned()).collect();
            out.insert(m.id.clone(), Stamp { name: m.name.clone(), hash, files });
        }
        out
    }

    /// Brings packs that came with the app up to the ones it carries now. Packs the user has edited stay as they
    /// are. Gives the names of those that changed.
    pub fn follow_catalog(&self) -> Vec<String> {
        self.follow(&catalog())
    }

    fn follow(&self, shipped: &[(Arc<Manifest>, PathBuf)]) -> Vec<String> {
        let mut changed = Vec::new();
        // Copied first: installing takes the same lock.
        let mine = self.packs.read().clone();
        for (manifest, installed) in mine {
            let Some((_, new)) = shipped.iter().find(|(m, _)| m.id == manifest.id) else { continue };
            let origin = std::fs::read_to_string(installed.join(ORIGIN)).unwrap_or_default();
            let mut parts = origin.split(' ').map(|p| u64::from_str_radix(p, 16).unwrap_or(0));
            let (whole, texts) = (parts.next().unwrap_or(0), parts.next());
            let edited = texts.is_some_and(|t| t != contents(&installed, false));
            if whole != contents(new, true) && !edited {
                match self.install_from(new) {
                    Ok(()) => changed.push(manifest.name.clone()),
                    Err(error) => log::warn!("updating {}: {error:#}", manifest.name),
                }
            }
        }
        changed
    }

    pub fn install(&self, id: &str) -> Result<()> {
        let catalog = crate::paths::catalog_dir().context("no pack catalog beside the app")?;
        self.install_from(&catalog.join(id))
    }

    pub fn install_from(&self, dir: &Path) -> Result<()> {
        let manifest = read_manifest(dir)?;
        if !manifest.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            bail!("invalid pack id {:?}", manifest.id);
        }
        let target = self.dir.join(&manifest.id);
        let staging = self.dir.join(format!(".{}.new", manifest.id));
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging)?;
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().to_string();
            if !entry.file_type()?.is_file() {
                continue;
            }
            // The catalog keeps grammars compressed, so packs nobody uses take almost no space.
            if let Some(plain) = name.strip_suffix(".gz") {
                let output = std::process::Command::new("gunzip").arg("-c").arg(entry.path()).output()?;
                if !output.status.success() {
                    bail!("could not unpack {name}");
                }
                std::fs::write(staging.join(plain), output.stdout)?;
            } else {
                std::fs::copy(entry.path(), staging.join(&name))?;
            }
        }
        std::fs::write(staging.join(ORIGIN), format!("{:x} {:x}", contents(dir, true), contents(dir, false)))?;
        let _ = std::fs::remove_dir_all(&target);
        std::fs::rename(&staging, &target)?;
        self.loaded.lock().remove(&manifest.id);
        self.reload();
        Ok(())
    }

    pub fn uninstall(&self, id: &str) -> Result<()> {
        let dir = self.packs.read().iter().find(|(m, _)| m.id == id).map(|(_, d)| d.clone());
        if let Some(dir) = dir {
            std::fs::remove_dir_all(dir)?;
        }
        self.reload();
        Ok(())
    }
}

/// The packs that can be installed without a network.
pub fn catalog() -> Vec<(Arc<Manifest>, PathBuf)> {
    crate::paths::catalog_dir().map(|dir| read_packs(&dir)).unwrap_or_default()
}

pub fn find_for_path<'a>(
    mut packs: impl Iterator<Item = &'a Arc<Manifest>> + Clone,
    path: &Path,
) -> Option<&'a Arc<Manifest>> {
    let name = path.file_name()?.to_str()?;
    if let Some(found) = packs.clone().find(|m| m.filenames.iter().any(|f| f == name)) {
        return Some(found);
    }
    let extension = path.extension()?.to_str()?;
    packs.find(|m| m.extensions.iter().any(|e| e.eq_ignore_ascii_case(extension)))
}

/// Remembers what a pack was installed from, and what it looked like then.
const ORIGIN: &str = ".origin";

/// A hash of a pack's files: its texts, and with `grammar` the size of the compiled part as well.
fn contents(dir: &Path, grammar: bool) -> u64 {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_file() && p.file_name().is_some_and(|n| !n.to_string_lossy().starts_with('.'))).collect();
    files.sort();
    let mut hash = 0xcbf29ce484222325u64;
    let mut add = |bytes: &[u8]| bytes.iter().for_each(|b| hash = (hash ^ *b as u64).wrapping_mul(0x100000001b3));
    for file in files {
        let name = file.file_name().unwrap_or_default().to_string_lossy().to_string();
        if name.starts_with("grammar.") {
            if grammar {
                add(&std::fs::metadata(&file).map_or(0, |m| m.len()).to_le_bytes());
            }
            continue;
        }
        add(name.as_bytes());
        add(&std::fs::read(&file).unwrap_or_default());
    }
    hash
}

fn read_manifest(dir: &Path) -> Result<Manifest> {
    let path = dir.join("pack.toml");
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

fn read_packs(dir: &Path) -> Vec<(Arc<Manifest>, PathBuf)> {
    let mut packs = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with('.') || !entry.path().is_dir() {
            continue;
        }
        match read_manifest(&entry.path()) {
            Ok(manifest) => packs.push((Arc::new(manifest), entry.path())),
            Err(error) => log::warn!("skipping pack: {error:#}"),
        }
    }
    packs.sort_by(|a, b| a.0.name.to_lowercase().cmp(&b.0.name.to_lowercase()));
    packs
}

fn load_pack(manifest: Arc<Manifest>, dir: &Path) -> Result<Loaded> {
    let mut library_path = dir.join(format!("grammar.{}", std::env::consts::DLL_EXTENSION));
    let packed = dir.join(format!("grammar.{}.gz", std::env::consts::DLL_EXTENSION));
    if let (false, Ok(size)) = (library_path.exists(), std::fs::metadata(&packed).map(|m| m.len())) {
        // One the app carries and nobody added, used for a single look. Unpacked once.
        library_path = crate::paths::cache_dir().join("grammars").join(format!("{}-{size}.{}", manifest.id, std::env::consts::DLL_EXTENSION));
        if !library_path.exists() {
            let output = std::process::Command::new("gunzip").arg("-c").arg(&packed).output()?;
            anyhow::ensure!(output.status.success(), "could not unpack {}", packed.display());
            std::fs::create_dir_all(library_path.parent().unwrap())?;
            let staging = library_path.with_extension(format!("new{}", std::process::id()));
            std::fs::write(&staging, output.stdout)?;
            std::fs::rename(&staging, &library_path)?;
        }
    }
    // SAFETY: a grammar is generated C with one exported constructor and no global initialisers. Packs
    // are code the user chose to install, like any plugin.
    let (library, language) = unsafe {
        let library = libloading::Library::new(&library_path)
            .with_context(|| format!("loading {}", library_path.display()))?;
        let symbol = format!("tree_sitter_{}", manifest.grammar);
        let constructor: libloading::Symbol<unsafe extern "C" fn() -> *const ()> =
            library.get(symbol.as_bytes()).with_context(|| format!("{symbol} is missing"))?;
        let language = Language::new(tree_sitter_language::LanguageFn::from_raw(*constructor));
        (library, language)
    };
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).ok();
    let highlights = Query::new(&language, &read("highlights.scm").unwrap_or_default()).context("highlights.scm")?;
    let styles = highlights.capture_names().iter().map(|name| Style::from_capture(name)).collect();
    let optional = |name: &str| -> Result<Option<Query>> {
        read(name).map(|text| Query::new(&language, &text).with_context(|| name.to_string())).transpose()
    };
    let symbols = optional("symbols.scm")?;
    let runnables = optional("runnables.scm")?;
    Ok(Loaded { manifest, language, highlights, styles, symbols, runnables, keywords: Default::default(), _library: Some(library) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_follow_the_app_unless_edited() {
        let base = std::env::temp_dir().join(format!("phoenix-test-packs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let ship = |id: &str, note: &str| {
            let dir = base.join("shipped").join(id);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("pack.toml"), format!("id = \"{id}\"\nname = \"{id}\"\ngrammar = \"{id}\"\ndescription = \"{note}\"\n")).unwrap();
        };
        let shipped = || read_packs(&base.join("shipped"));
        ship("a", "one");
        ship("b", "one");
        let mine = Registry::at(base.join("mine"));
        for (_, dir) in shipped() {
            mine.install_from(&dir).unwrap();
        }
        assert!(mine.follow(&shipped()).is_empty());
        // The app brings new versions of both, but one was edited here.
        let edited = base.join("mine/b/pack.toml");
        std::fs::write(&edited, std::fs::read_to_string(&edited).unwrap() + "color = \"#fff\"\n").unwrap();
        ship("a", "two");
        ship("b", "two");
        assert_eq!(mine.follow(&shipped()), ["a"]);
        assert_eq!(mine.manifest("a").unwrap().description, "two");
        assert!(mine.follow(&shipped()).is_empty());
        // Packs installed before this was recorded count as untouched.
        std::fs::remove_file(base.join("mine/b").join(ORIGIN)).unwrap();
        assert_eq!(mine.follow(&shipped()), ["b"]);
        let _ = std::fs::remove_dir_all(base);
    }
}
