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
            .is_some_and(|name| name == husk_runtime::MANIFEST_FILE)
}

impl Runtime {
    pub(super) async fn load_entry(&mut self, name: &str, path: &Path) -> anyhow::Result<()> {
        if is_husk_package(path) {
            return self.load_plugin_package(name, path).await;
        }
        self.load_plugin_at(
            name,
            path.to_string_lossy(),
            &plugin_source(path)?,
        )
        .await
    }
}

pub(super) fn plugin_display_path(plugin: &str) -> String {
    plugin
        .strip_prefix(crate::assets::BUNDLED_ASSET_PREFIX)
        .unwrap_or(plugin)
        .to_string()
}
