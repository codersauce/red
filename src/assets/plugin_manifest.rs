//! Maps each plugin entry point to its owning manifest, including individual
//! scripts stored alongside unrelated scripts. Lookup observes missing paths
//! as well as existing ones so reload detects creation and deletion.

use super::*;
use anyhow::{Context, Result};
use toml::Value;

pub const PLUGIN_MANIFEST_FILE: &str = "red-plugin.toml";
const MANIFEST_LIMIT: u64 = 1024 * 1024;

pub(crate) struct Manifest {
    pub path: PathBuf,
    pub source: String,
    pub single_file: bool,
}

pub(crate) fn find(entry: &Path, observe: &mut dyn FnMut(&Path)) -> Result<Option<Manifest>> {
    let mut found = None;
    let canonical = entry.canonicalize().ok();
    let matches = |path: &Path| {
        path == entry
            || canonical
                .as_ref()
                .zip(path.canonicalize().ok().as_ref())
                .is_some_and(|(a, b)| a == b)
    };
    let adjacent = entry
        .extension()
        .filter(|ext| *ext == "hk")
        .map(|_| (script_manifest(entry), true));
    let directories = entry
        .ancestors()
        .skip(1)
        .map(|root| (root.join(PLUGIN_MANIFEST_FILE), false));
    for (path, single_file) in adjacent.into_iter().chain(directories) {
        observe(&path);
        if !path.is_file() {
            continue;
        }
        let source = read(&path)?;
        if !single_file {
            let doc: Value = toml::from_str(&source)
                .with_context(|| format!("failed to parse plugin manifest {}", path.display()))?;
            let target = doc
                .get("plugin")
                .and_then(|p| p.get("husk_manifest").or_else(|| p.get("entry")))
                .and_then(Value::as_str);
            let root = path.parent().expect("manifest path");
            let owns_script = target.is_some_and(|s| matches(&root.join(s)));
            let owns_rpc = doc.get("rpc").is_some() && matches(&path);
            if !owns_script && !owns_rpc {
                continue;
            }
        }
        anyhow::ensure!(
            found.is_none(),
            "competing plugin manifests for {}",
            entry.display()
        );
        found = Some(Manifest {
            path,
            source,
            single_file,
        });
    }
    Ok(found)
}

pub(crate) fn read(path: &Path) -> Result<String> {
    husk_package::read_document_text(path, MANIFEST_LIMIT)
        .with_context(|| format!("failed to read plugin manifest {}", path.display()))
}

/// A development asset can belong to a directory package. Make its language
/// selection portable when ejecting the one script, without copying sibling
/// plugins, resources or executable companions.
fn portable(path: &Path) -> Result<Option<String>> {
    let name = path
        .file_name()
        .and_then(|p| p.to_str())
        .context("script name")?;
    if let Some(manifest) = find(path, &mut |_| {})? {
        if manifest.single_file {
            return Ok(Some(manifest.source));
        }
        let mut doc: Value = toml::from_str(&manifest.source)?;
        let plugin = doc
            .get_mut("plugin")
            .and_then(Value::as_table_mut)
            .context("missing plugin table")?;
        if !plugin.contains_key("semantic_profile") {
            return Ok(None);
        }
        plugin.insert("entry".into(), Value::String(name.into()));
        let mut result = toml::Table::new();
        result.insert("plugin".into(), Value::Table(std::mem::take(plugin)));
        return Ok(Some(toml::to_string(&result)?));
    }
    let metadata = path.with_file_name("package.json");
    if !metadata.is_file() {
        return Ok(None);
    }
    let json: serde_json::Value = serde_json::from_str(&read(&metadata)?)?;
    let Some(profile) = json
        .get("semantic_profile")
        .or_else(|| json.get("semanticProfile"))
    else {
        return Ok(None);
    };
    let id = path
        .file_stem()
        .and_then(|s| s.to_str())
        .context("script stem")?;
    let converted = serde_json::json!({"plugin":{
        "id":id,"entry":name,"semantic_profile":profile,
        "name":json["name"].as_str().unwrap_or(id),"version":json["version"].as_str().unwrap_or("0.0.0"),
        "red_api":json["red_api_version"].as_str().unwrap_or("*"),
    }});
    Ok(Some(toml::to_string(&converted)?))
}

pub(super) fn eject(
    asset: &ResolvedRuntimeAsset,
    target: &Path,
    contents: &str,
    force: bool,
) -> Result<()> {
    use husk_package::publication;
    let manifest = match &asset.path {
        Some(path) => portable(path)?,
        None => bundled_plugin_specifier(&asset.file)
            .and_then(|s| bundled_plugin_manifest(&s))
            .map(str::to_owned),
    };
    let metadata_path = script_manifest(target);
    publication::transaction(target.parent().expect("asset directory"), |tx| {
        let original = publication::read_optional_regular_file(target)?;
        let metadata = publication::read_optional_regular_file(&metadata_path)?;
        anyhow::ensure!(
            force || (original.is_none() && metadata.is_none()),
            "plugin source or manifest already exists in {}",
            target.display()
        );
        tx.write(target, original, contents.as_bytes())?;
        if let Some(data) = manifest {
            tx.write(&metadata_path, metadata, data.as_bytes())?;
            find(target, &mut |_| {})?;
        } else if metadata.is_some() {
            fs::remove_file(&metadata_path)?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_script_has_one_manifest_even_across_nested_package_roots() {
        let tree = tempfile::tempdir().unwrap();
        let outer = tree.path();
        let inner = outer.join("src");
        fs::create_dir(&inner).unwrap();
        let source = inner.join("main.hk");
        fs::write(&source, "").unwrap();
        fs::write(
            outer.join(PLUGIN_MANIFEST_FILE),
            "[plugin]\nentry='src/main.hk'\nsemantic_profile='native'\n",
        )
        .unwrap();
        let manifest = portable(&source).unwrap().unwrap();
        let copy: Value = toml::from_str(&manifest).unwrap();
        assert_eq!(copy["plugin"]["entry"].as_str(), Some("main.hk"));
        assert_eq!(copy["plugin"]["semantic_profile"].as_str(), Some("native"));
        for conflict in [script_manifest(&source), inner.join(PLUGIN_MANIFEST_FILE)] {
            fs::write(&conflict, "[plugin]\nentry='main.hk'\n").unwrap();
            assert!(find(&source, &mut |_| {}).is_err());
            fs::remove_file(conflict).unwrap();
        }
    }
}
