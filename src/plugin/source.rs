//! Dispatch for bundled source, single-file source and package manifest entrypoints.

use super::Runtime;
use std::{borrow::Cow, fs, path::Path};

pub(super) fn plugin_source(path: impl AsRef<Path>) -> anyhow::Result<Cow<'static, str>> {
    let path = path.as_ref();
    if let Some(spec) = path
        .to_str()
        .filter(|spec| crate::assets::is_bundled_plugin_specifier(spec))
    {
        return crate::assets::bundled_plugin_contents(spec)
            .map(Cow::Borrowed)
            .ok_or_else(|| anyhow::anyhow!("bundled plugin `{spec}` was not found"));
    }
    if super::runtime::lua::is_entry(path) {
        return Ok(Cow::Owned(super::runtime::lua::read_entry(path)?));
    }
    Ok(Cow::Owned(fs::read_to_string(path)?))
}

pub(super) fn is_husk_package(path: impl AsRef<Path>) -> bool {
    let path = path.as_ref();
    !path
        .to_str()
        .is_some_and(crate::assets::is_bundled_plugin_specifier)
        && path
            .file_name()
            .is_some_and(|name| name == husk::MANIFEST_FILE)
}

impl Runtime {
    /// Loads an entry using the language profile in its Red plugin manifest.
    pub async fn load_plugin_from_path(&mut self, name: &str, path: &Path) -> anyhow::Result<()> {
        self.load_entry(
            name,
            path,
            super::registry::entry_profile(path)?,
            &mut PluginInputs::default(),
        )
        .await
    }

    pub(super) async fn load_entry(
        &mut self,
        name: &str,
        path: &Path,
        profile: husk::SemanticProfile,
        inputs: &mut PluginInputs,
    ) -> anyhow::Result<()> {
        if is_husk_package(path) {
            return self.load_package(name, path, profile);
        }
        self.load_source(
            name,
            &path.to_string_lossy(),
            &plugin_source(path)?,
            profile,
            inputs,
        )
    }
}

pub(super) fn plugin_display_path(plugin: &str) -> String {
    plugin
        .strip_prefix(crate::assets::BUNDLED_ASSET_PREFIX)
        .unwrap_or(plugin)
        .to_string()
}

pub(super) fn plugin_metadata_path(plugin: &str) -> Option<std::path::PathBuf> {
    (!crate::assets::is_bundled_plugin_specifier(plugin))
        .then(|| {
            Path::new(plugin)
                .parent()
                .map(|directory| directory.join("package.json"))
        })
        .flatten()
}

/// Paths that can affect the current plugin, including failed module probes.
/// Only a changed input triggers parsing the manifest and discovering a new graph.
#[derive(Default)]
pub(super) struct PluginInputs(std::collections::BTreeMap<std::path::PathBuf, Option<FileStamp>>);

#[derive(PartialEq)]
struct FileStamp {
    symlink: bool,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
    modified: Option<std::time::SystemTime>,
    length: u64,
}

impl FileStamp {
    fn read(path: &Path) -> Option<Self> {
        let metadata = fs::symlink_metadata(path).ok()?;
        let symlink = metadata.is_symlink();
        let metadata = if symlink {
            fs::metadata(path).unwrap_or(metadata)
        } else {
            metadata
        };
        Some(Self {
            symlink,
            #[cfg(unix)]
            identity: {
                use std::os::unix::fs::MetadataExt as _;
                (
                    metadata.dev(),
                    metadata.ino(),
                    metadata.ctime(),
                    metadata.ctime_nsec(),
                )
            },
            modified: metadata.modified().ok(),
            length: metadata.len(),
        })
    }
}

impl PluginInputs {
    pub(super) fn observe(&mut self, path: &Path) {
        self.0
            .entry(path.to_owned())
            .or_insert_with(|| FileStamp::read(path));
    }

    pub(super) fn extend(&mut self, other: Self) {
        for (path, stamp) in other.0 {
            self.0.entry(path).or_insert(stamp);
        }
    }

    pub(super) fn changed(&self) -> bool {
        self.0
            .iter()
            .any(|(path, previous)| FileStamp::read(path) != *previous)
    }
}
