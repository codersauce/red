//! Resolution for single-file plugins, embedded modules and package-local source.
use std::{
    collections::HashSet,
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
};

use anyhow::{bail, ensure, Context, Result};
use cap_std::{ambient_authority, fs::Dir};
use mlua::{chunk::ChunkMode, Lua, Table, Value};

use crate::{assets, plugin::package::PLUGIN_MANIFEST_FILE};

use std::{collections::BTreeMap, sync::Arc, time::SystemTime};
type Stamp = Option<(SystemTime, u64)>;
#[derive(Clone, Default)]
pub(in crate::plugin::runtime) struct Inputs {
    frozen: bool,
    pub(super) modules: Arc<Mutex<BTreeMap<String, String>>>,
    stamps: Arc<Mutex<BTreeMap<PathBuf, Stamp>>>,
    pub(super) sources: Arc<Mutex<BTreeMap<String, String>>>,
}
fn stamp(path: &Path) -> Stamp {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}
impl Inputs {
    pub(super) fn frozen(files: BTreeMap<String, String>) -> Self {
        Self {
            frozen: true,
            modules: Arc::new(Mutex::new(files)),
            ..Self::default()
        }
    }
    fn watch(&self, path: &Path) {
        self.stamps
            .lock()
            .unwrap()
            .insert(path.to_owned(), stamp(path));
    }
    pub(super) fn record(&self, path: &str, source: &str) -> Result<()> {
        let mut files = self.sources.lock().unwrap();
        ensure!(
            files.len() < 256
                && files.values().map(String::len).sum::<usize>() + source.len() <= 8 * 1024 * 1024,
            "plugin source graph exceeds limit"
        );
        files.insert(path.into(), source.into());
        Ok(())
    }
    pub(super) fn changed(&self) -> bool {
        self.stamps
            .lock()
            .unwrap()
            .iter()
            .any(|(p, s)| stamp(p) != *s)
    }
}

pub(crate) const MAX_SOURCE: usize = 4 * 1024 * 1024;

pub(crate) fn is_entry(path: impl AsRef<Path>) -> bool {
    path.as_ref().extension().is_some_and(|ext| ext == "lua")
}

/// A package owns its root. A loose name.lua owns the adjacent name/ directory.
pub(crate) fn module_root(path: &Path) -> PathBuf {
    if let Some(root) = path
        .ancestors()
        .skip(1)
        .find(|p| p.join(PLUGIN_MANIFEST_FILE).is_file())
    {
        return root.to_owned();
    }
    if path.file_name().is_some_and(|n| n == "init.lua") {
        return path.parent().unwrap_or(Path::new(".")).to_owned();
    }
    path.with_extension("")
}

pub(crate) fn read_entry(path: &Path) -> Result<String> {
    let package = path
        .ancestors()
        .skip(1)
        .find(|p| p.join(PLUGIN_MANIFEST_FILE).is_file());
    let root = package
        .or_else(|| path.parent())
        .context("Lua entry has no parent")?;
    let dir = open_dir(root)?;
    read(&dir, path.strip_prefix(root)?)
}

fn open_dir(root: &Path) -> Result<Dir> {
    let root = if root.as_os_str().is_empty() {
        Path::new(".")
    } else {
        root
    };
    Dir::open_ambient_dir(root, ambient_authority())
        .with_context(|| format!("open module root {}", root.display()))
}

fn read(dir: &Dir, path: &Path) -> Result<String> {
    let file = dir
        .open(path)
        .with_context(|| format!("read Lua source {}", path.display()))?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= MAX_SOURCE as u64,
        "expected a Lua source file up to 4 MiB"
    );
    let mut source = String::new();
    file.take(MAX_SOURCE as u64 + 1)
        .read_to_string(&mut source)?;
    ensure!(source.len() <= MAX_SOURCE, "Lua source exceeds 4 MiB");
    Ok(source)
}

enum Root {
    Embedded(String),
    Files(Option<Dir>, PathBuf),
}

impl Root {
    fn for_entry(path: &str) -> Result<Self> {
        if assets::is_bundled_plugin_specifier(path) {
            return Ok(Self::Embedded(path.trim_end_matches(".lua").to_string()));
        }
        let root = module_root(Path::new(path));
        let dir = if root.is_dir() {
            ensure!(
                !root.is_symlink(),
                "Lua module directory cannot be a symbolic link"
            );
            Some(open_dir(&root)?)
        } else {
            None
        };
        Ok(Self::Files(dir, root))
    }

    fn source(&self, name: &str, inputs: &Inputs) -> Result<(String, String)> {
        ensure!(
            name.len() <= 128
                && name.split('.').all(|part| !part.is_empty()
                    && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')),
            "invalid package-local module name {name:?}"
        );
        let file = format!("{}.lua", name.replace('.', "/"));
        if let Self::Files(_, base) = self {
            inputs.watch(&base.join(&file));
        }
        match self {
            Self::Embedded(base) => {
                let path = format!("{base}/{file}");
                let source = assets::bundled_plugin_contents(&path)
                    .with_context(|| format!("missing embedded module {path}"))?;
                Ok((source.to_owned(), path))
            }
            Self::Files(Some(dir), root) => Ok((
                read(dir, Path::new(&file))?,
                root.join(file).display().to_string(),
            )),
            Self::Files(None, root) => bail!("module {name:?} not found under {}", root.display()),
        }
    }
}

pub(super) fn install_require(
    lua: &Lua,
    env: &Table,
    red: &Table,
    path: &str,
    inputs: Inputs,
) -> Result<Table> {
    let root = Root::for_entry(path)?;
    let cache = lua.create_table()?;
    cache.set("red", red.clone())?;
    let loading = Mutex::new(HashSet::new());
    let module_env = env.clone();
    let gate = lua.create_table()?;
    let closed = gate.clone();
    env.set(
        "require",
        lua.create_function(move |lua, name: String| {
            let previous: Value = cache.raw_get(name.as_str())?;
            if !previous.is_nil() {
                return Ok(previous);
            }
            if closed.get::<bool>("closed")? {
                return Err(mlua::Error::runtime(format!(
                    "require {name:?} at module load time"
                )));
            }
            {
                let mut stack = loading.lock().unwrap();
                if stack.len() >= 32 || !stack.insert(name.clone()) {
                    return Err(mlua::Error::runtime(format!(
                        "cyclic or too deep import of {name:?}"
                    )));
                }
            }
            let loaded = (|| {
                let (source, path) = if inputs.frozen {
                    (
                        inputs
                            .modules
                            .lock()
                            .unwrap()
                            .get(&name)
                            .cloned()
                            .ok_or_else(|| {
                                mlua::Error::runtime("module absent from loaded generation")
                            })?,
                        format!("{name}.lua"),
                    )
                } else {
                    let res = root.source(&name, &inputs).map_err(mlua::Error::external)?;
                    inputs
                        .modules
                        .lock()
                        .unwrap()
                        .insert(name.clone(), res.0.clone());
                    res
                };
                inputs
                    .record(&path, &source)
                    .map_err(mlua::Error::external)?;
                let result: Value = lua
                    .load(&source)
                    .set_name(format!("@{path}"))
                    .set_mode(ChunkMode::Text)
                    .set_environment(module_env.clone())
                    .eval()?;
                if result.is_nil() {
                    return Err(mlua::Error::runtime(format!(
                        "module {name:?} must return a value"
                    )));
                }
                cache.raw_set(name.as_str(), result.clone())?;
                Ok(result)
            })();
            loading.lock().unwrap().remove(&name);
            loaded
        })?,
    )?;
    Ok(gate)
}
