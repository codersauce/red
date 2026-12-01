//! Offline author tools. The same binary supplies the interpreter, reference
//! and examples and supervises each draft in an isolated editor process.
mod cli;
mod skills;
mod templates;
mod worker;

pub(crate) use super::runtime::lua::catalog;
use super::{
    package::{PluginPackageManifest, PLUGIN_MANIFEST_FILE},
    runtime::lua,
};
use crate::assets;
use anyhow::{ensure, Context, Result};
pub use cli::{run, AuthorCommand};
use std::path::{Path, PathBuf};
pub(crate) use worker::{check_workspace, worker as run_worker, Job};

struct Package {
    id: String,
    path: String,
    source: String,
    manifest: Option<PluginPackageManifest>,
}

fn bundled(name: &str) -> Result<String> {
    ensure!(
        !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
        "invalid bundle name"
    );
    assets::bundled_plugin_specifier(&format!("{name}.lua"))
        .with_context(|| format!("no bundled Lua plugin {name}"))
}

impl Package {
    fn load(path: &str) -> Result<Self> {
        if let Some(name) = path.strip_prefix('@') {
            let path = bundled(name)?;
            let source = assets::bundled_plugin_contents(&path).unwrap().to_owned();
            return Ok(Self {
                id: name.to_owned(),
                path,
                source,
                manifest: None,
            });
        }
        let path = Path::new(path);
        let directory = if path.is_dir() {
            path
        } else {
            path.parent().context("no package directory")?
        };
        let root = directory
            .ancestors()
            .find(|p| p.join(PLUGIN_MANIFEST_FILE).is_file());
        let manifest = root.map(PluginPackageManifest::load).transpose()?;
        let (id, entry) = if let Some(m) = &manifest {
            ensure!(
                m.uses_lua(),
                "expected entry = \"init.lua\" in red-plugin.toml"
            );
            let entry = m.script_entry(root.unwrap()).unwrap();
            ensure!(
                path == root.unwrap()
                    || path == entry
                    || path == root.unwrap().join(PLUGIN_MANIFEST_FILE),
                "check the package directory or its declared entry"
            );
            (m.plugin.id.to_string(), entry)
        } else {
            let entry = if path.is_dir() {
                let adjacent = path.with_extension("lua");
                if adjacent.is_file() {
                    adjacent
                } else {
                    path.join("init.lua")
                }
            } else {
                path.to_owned()
            };
            ensure!(
                lua::is_entry(&entry),
                "expected a Lua entry or package directory"
            );
            let name = if entry.file_name().is_some_and(|s| s == "init.lua") {
                directory.file_name()
            } else {
                entry.file_stem()
            };
            (
                name.context("missing plugin name")?
                    .to_string_lossy()
                    .to_string(),
                entry,
            )
        };
        let source = lua::read_entry(&entry)?;
        Ok(Self {
            id,
            path: entry.to_string_lossy().to_string(),
            source,
            manifest,
        })
    }

    fn tests(&self) -> Result<Vec<(String, String)>> {
        if assets::is_bundled_plugin_specifier(&self.path) {
            return Ok(assets::lua_tests(&self.id));
        }
        let root = lua::module_root(Path::new(&self.path));
        let tests = root.join("tests");
        if !tests.is_dir() {
            return Ok(Vec::new());
        }
        ensure!(
            !tests.is_symlink(),
            "test directory must be inside the plugin"
        );
        let mut files = Vec::new();
        for entry in std::fs::read_dir(&tests)? {
            let entry = entry?;
            if lua::is_entry(entry.path()) {
                ensure!(
                    files.len() < 128 && entry.file_type()?.is_file(),
                    "invalid test source"
                );
                files.push(entry.path());
            }
        }
        files.sort();
        let mut total = 0;
        files
            .into_iter()
            .map(|file| {
                let src = lua::read_entry(&file)?;
                total += src.len();
                ensure!(total <= 4 * 1024 * 1024, "test sources exceed 4 MiB");
                Ok((file.display().to_string(), src))
            })
            .collect()
    }
}

fn absolute(path: &Path) -> Result<String> {
    if path.to_str().is_some_and(|s| s.starts_with('@')) {
        return Ok(path.to_string_lossy().to_string());
    }
    Ok(std::path::absolute(path)?.to_string_lossy().into_owned())
}

pub(crate) fn help(query: &str) -> serde_json::Value {
    if let Some(name) = query.strip_prefix("skill ") {
        return serde_json::json!({"guide":skills::show(name).ok()});
    }
    if let Some(name) = query.strip_prefix("example ") {
        return templates::find(name)
            .map(|t| serde_json::json!({"source":t.code,"test":t.test}))
            .unwrap_or_else(|err| serde_json::json!({"error":err.to_string()}));
    }
    if let Some(prefix) = query.strip_prefix("events ") {
        return catalog::events(prefix);
    }
    if let Some(event) = catalog::describe_event(query) {
        return event;
    }
    if let Ok(symbol) = catalog::lookup(query) {
        serde_json::json!({"symbol":symbol,"signature":symbol.signature(),
            "example":symbol.recipe.and_then(|id|templates::find(id).ok()).map(|t|t.code)})
    } else {
        serde_json::json!({"matches":catalog::search(query)})
    }
}
