//! Maps each plugin entry point to its owning manifest, including individual
//! scripts stored alongside unrelated scripts. Lookup observes missing paths
//! as well as existing ones so reload detects creation and deletion.

use super::*;
use anyhow::{Context, Result};
use toml::Value;

pub const PLUGIN_MANIFEST_FILE: &str = "red-plugin.toml";

pub(crate) struct Manifest {
    pub path: PathBuf,
    pub source: String,
    pub script: Option<PathBuf>,
}

pub(crate) fn find(entry: &Path, observe: &mut dyn FnMut(&Path)) -> Result<Option<Manifest>> {
    find_with(entry, observe, read)
}

pub(crate) fn find_with(
    entry: &Path,
    observe: &mut dyn FnMut(&Path),
    read: fn(&Path) -> Result<String>,
) -> Result<Option<Manifest>> {
    let mut found: Option<Manifest> = None;
    let canonical = entry.canonicalize().ok();
    let matches = |path: &Path| {
        path == entry
            || canonical
                .as_ref()
                .zip(path.canonicalize().ok().as_ref())
                .is_some_and(|(a, b)| a == b)
    };
    let candidates = canonical
        .as_deref()
        .filter(|p| *p != entry)
        .into_iter()
        .chain(std::iter::once(entry))
        .flat_map(|entry| {
            let adjacent = entry
                .extension()
                .filter(|ext| *ext == "hk")
                .map(|_| (script_manifest(entry), Some(entry)));
            let directories = entry
                .ancestors()
                .skip(1)
                .map(|root| (root.join(PLUGIN_MANIFEST_FILE), None));
            adjacent.into_iter().chain(directories)
        });
    for (path, script) in candidates {
        observe(&path);
        if !path.is_file() {
            continue;
        }
        if found.as_ref().is_some_and(|m| {
            m.path == path
                || m.path
                    .canonicalize()
                    .ok()
                    .zip(path.canonicalize().ok())
                    .is_some_and(|(a, b)| a == b)
        }) {
            continue;
        }
        let source = read(&path)?;
        if script.is_none() {
            let doc: Value = match toml::from_str(&source) {
                Ok(doc) => doc,
                Err(_) if found.is_some() => continue,
                Err(e) => {
                    return Err(e).with_context(|| {
                        format!("failed to parse plugin manifest {}", path.display())
                    })
                }
            };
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
            script: script.map(Path::to_owned),
        });
    }
    Ok(found)
}

/// Existing directory metadata follows the spelling the user configured.
pub(crate) fn json_metadata(entry: &Path, observe: &mut dyn FnMut(&Path)) -> Option<PathBuf> {
    let configured = entry.with_file_name("package.json");
    observe(&configured);
    if configured.is_file() {
        return Some(configured);
    }
    let real = entry.canonicalize().ok()?.with_file_name("package.json");
    if real == configured {
        return None;
    }
    observe(&real);
    real.is_file().then_some(real)
}

pub(crate) fn read(path: &Path) -> Result<String> {
    fs::read_to_string(path)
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
        if manifest
            .script
            .as_deref()
            .is_some_and(|s| s.file_name() == path.file_name())
        {
            return Ok(Some(manifest.source));
        }
        let mut doc: Value = toml::from_str(&manifest.source)?;
        let plugin = doc
            .get_mut("plugin")
            .and_then(Value::as_table_mut)
            .context("missing plugin table")?;
        plugin.insert("entry".into(), Value::String(name.into()));
        let mut result = toml::Table::new();
        result.insert("plugin".into(), Value::Table(std::mem::take(plugin)));
        for key in ["activation", "keymaps"] {
            if let Some(value) = doc.get(key) {
                result.insert(key.into(), value.clone());
            }
        }
        return Ok(Some(toml::to_string(&result)?));
    }
    let Some(metadata) = json_metadata(path, &mut |_| {}) else {
        return Ok(None);
    };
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
    let id = match crate::plugin_contract::catalog::PluginId::parse(id) {
        Ok(id) => id.to_string(),
        Err(_) => format!(
            "script-{}",
            &husk_package::publication::hex_digest(name.as_bytes())[..12]
        ),
    };
    let version = semver::Version::parse(json["version"].as_str().unwrap_or("0.0.0"))?;
    let current = format!("^{}", crate::plugin_contract::RED_HOST_API_VERSION);
    let requirement =
        semver::VersionReq::parse(json["red_api_version"].as_str().unwrap_or(&current))?;
    let events: Vec<String> = json
        .get("activation_events")
        .cloned()
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default();
    let converted = serde_json::json!({"plugin":{
        "id":id,"entry":name,"semantic_profile":profile,
        "name":json["name"].as_str().unwrap_or(&id),"version":version,
        "red_api":requirement,
    },"activation":{"events":events}});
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
    #[cfg(unix)]
    #[test]
    fn linked_json_package_keeps_its_profile_and_activation_on_ejection() {
        let source = tempfile::tempdir().unwrap();
        let script = source.path().join("script.hk");
        let destination = tempfile::tempdir().unwrap();
        let alias = destination.path().join("Alias.hk");
        fs::write(&script, "").unwrap();
        fs::write(source.path().join("package.json"),r#"{"name":"sample","semantic_profile":"native","activation_events":["onCommand:Sample"]}"#).unwrap();
        std::os::unix::fs::symlink(script, &alias).unwrap();
        let copy = portable(&alias).unwrap().unwrap();
        let m: crate::plugin::package::PluginPackageManifest = toml::from_str(&copy).unwrap();
        assert_eq!(m.plugin.semantic_profile, husk::SemanticProfile::Native);
        assert_eq!(m.activation.events, ["onCommand:Sample"]);
    }

    #[cfg(unix)]
    #[test]
    fn linked_script_uses_its_targets_manifest_and_ejects_a_matching_entry() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("source.hk");
        let link = dir.path().join("alias.hk");
        fs::write(&script, "").unwrap();
        fs::write(script_manifest(&script),"[plugin]\nentry='source.hk'\nsemantic_profile='native'\n[activation]\ncommands=['Hello']\n").unwrap();
        std::os::unix::fs::symlink(&script, &link).unwrap();
        let entry = find(&link, &mut |_| {}).unwrap().unwrap();
        assert_eq!(entry.script.unwrap(), script.canonicalize().unwrap());
        let portable: Value = toml::from_str(&portable(&link).unwrap().unwrap()).unwrap();
        assert_eq!(portable["plugin"]["entry"].as_str(), Some("alias.hk"));
        assert_eq!(
            portable["activation"]["commands"][0].as_str(),
            Some("Hello")
        );
    }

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
