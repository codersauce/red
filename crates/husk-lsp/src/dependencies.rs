//! Read-only indexing for locked Husk extension adapters.

use std::collections::BTreeMap;
#[cfg(test)]
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context;

use husk_package::{
    LOCK_FILE, PackageLimits, discover_manifest, module_declaration_source, publication,
    read_manifest, read_package_lock,
};
use husk_types::ModuleDescriptor;
use husk_wasm::{WasmCompileOptions, WasmComponent};
#[cfg(test)]
use publication::hex_digest;

pub(crate) struct DependencyIndex {
    pub(crate) modules: Vec<ModuleDescriptor>,
    pub(crate) stubs: Vec<(PathBuf, String)>,
    pub(crate) diagnostics: Vec<String>,
}

/// Reuse decoded Wasm interfaces for the exact verified component input.
#[derive(Default)]
pub(crate) struct DependencyCache(BTreeMap<String, CachedInterface>);

struct CachedInterface {
    manifest: husk_extension::ExtensionManifest,
    digest: String,
    descriptor: ModuleDescriptor,
}

pub(crate) fn index_dependencies(root: &Path, cache: &mut DependencyCache) -> DependencyIndex {
    let mut index = DependencyIndex {
        modules: Vec::new(),
        stubs: Vec::new(),
        diagnostics: Vec::new(),
    };
    if let Err(error) = index_dependencies_inner(root, &mut index, cache) {
        index
            .diagnostics
            .push(format!("could not index Husk extensions: {error:#}"));
    }
    index
}

fn index_dependencies_inner(
    root: &Path,
    index: &mut DependencyIndex,
    cache: &mut DependencyCache,
) -> anyhow::Result<()> {
    let mut prior = std::mem::take(&mut cache.0);
    let Ok(manifest_path) = discover_manifest(root) else {
        return Ok(());
    };
    let package_root = manifest_path
        .parent()
        .context("Husk.toml has no parent directory")?;
    let limits = PackageLimits::default();
    let manifest = read_manifest(&manifest_path, limits.max_manifest_bytes)?;
    if manifest.extensions.is_empty() {
        return Ok(());
    }
    let lock_path = package_root.join(LOCK_FILE);
    let lock = read_package_lock(&lock_path, limits.max_lock_bytes).with_context(|| {
        format!(
            "read `{}`; run `red husk install --locked --offline`",
            lock_path.display()
        )
    })?;
    lock.validate_manifest(&manifest)?;

    for (manifest_name, locked) in &lock.extensions {
        let relative = if package_root.join(&locked.source).is_dir() {
            &locked.source
        } else if let Some(artifact) = &locked.artifact {
            artifact
        } else {
            index.diagnostics.push(format!("extension `{manifest_name}` is not installed or vendored; run `red husk install --locked --offline`"));
            continue;
        };
        let bundle = match locked.verified_bundle(package_root, manifest_name, relative) {
            Ok(bundle) => bundle,
            Err(e) => {
                index.diagnostics.push(format!(
                    "extension `{manifest_name}` at `{}` is invalid: {e:#}",
                    relative.display()
                ));
                continue;
            }
        };
        let digest = bundle.digest().to_string();
        let report = match locked.verified_report(bundle.root(), manifest_name) {
            Ok(report) => report,
            Err(e) => {
                index.diagnostics.push(format!(
                    "extension `{manifest_name}` adapter report is unavailable: {e:#}"
                ));
                if locked.report_sha256.is_some() {
                    continue;
                }
                None
            }
        };
        let raw = if let Some(previous) = prior.remove(manifest_name)
            && previous.manifest == *bundle.manifest()
            && previous.digest == digest
        {
            previous.descriptor
        } else {
            match WasmComponent::from_bundle(&bundle, WasmCompileOptions::default()) {
                Ok(component) => component.descriptor().clone(),
                Err(error) => {
                    index.diagnostics.push(format!(
                        "extension `{manifest_name}` cannot be inspected: {error:#}"
                    ));
                    continue;
                }
            }
        };
        let mut descriptor = raw.clone();
        cache.0.insert(
            manifest_name.clone(),
            CachedInterface {
                manifest: bundle.manifest().clone(),
                digest: digest.clone(),
                descriptor: raw,
            },
        );
        if let Some(report) = report
            && let Err(error) = enrich_documentation(&mut descriptor, &report)
        {
            index.diagnostics.push(format!(
                "extension `{manifest_name}` adapter documentation is invalid: {error}"
            ));
        }
        let declaration = module_declaration_source(&descriptor)?;
        let stub_path = dependency_stub_path(package_root, &digest, descriptor.name.as_str());
        write_stub(package_root, &stub_path, &declaration)?;
        index.stubs.push((stub_path, declaration));
        index.modules.push(descriptor);
    }
    index
        .modules
        .sort_by(|left, right| left.name.cmp(&right.name));
    index.stubs.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(())
}

fn dependency_stub_path(root: &Path, digest: &str, module: &str) -> PathBuf {
    root.join(".husk")
        .join("lsp")
        .join(digest)
        .join(format!("{module}.hk"))
}

fn write_stub(root: &Path, path: &Path, source: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        path.starts_with(root),
        "dependency stub `{}` escapes package root `{}`",
        path.display(),
        root.display()
    );
    let parent = path
        .parent()
        .context("dependency stub path has no parent directory")?;
    let mut current = root.to_path_buf();
    for component in parent
        .strip_prefix(root)
        .context("dependency stub parent escapes package root")?
        .components()
    {
        current.push(component);
        publication::ensure_directory(&current)?;
    }
    publication::write_generated_file(path, source.as_bytes())
}

fn enrich_documentation(descriptor: &mut ModuleDescriptor, report: &[u8]) -> anyhow::Result<()> {
    let report: serde_json::Value =
        serde_json::from_slice(report).context("parse adapter report")?;
    let items = report
        .get("items")
        .or_else(|| report.pointer("/public_api/items"))
        .and_then(serde_json::Value::as_array)
        .context("adapter report omitted its selected items")?;
    let mut documentation = BTreeMap::<String, Option<String>>::new();
    for item in items {
        let Some(docs) = item
            .get("documentation")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|docs| !docs.is_empty())
        else {
            continue;
        };
        let Some(wit) = item.get("wit") else {
            continue;
        };
        let Some(declaration) = wit.get("declaration").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let member = declaration
            .split_once(':')
            .map_or_else(|| declaration.trim(), |(name, _)| name.trim());
        let owner = wit
            .get("owner_resource")
            .and_then(serde_json::Value::as_str);
        let raw_name = if member == "constructor" {
            let Some(owner) = owner else {
                continue;
            };
            format!("{owner}-new")
        } else if let Some(owner) = owner {
            format!("{owner}-{member}")
        } else {
            member.to_string()
        };
        let Ok(name) = husk_wasm::normalize_wit_name(&raw_name) else {
            continue;
        };
        documentation
            .entry(name)
            .and_modify(|existing| *existing = None)
            .or_insert_with(|| Some(docs.to_string()));
    }
    for function in descriptor.functions.iter_mut().chain(
        descriptor
            .interfaces
            .iter_mut()
            .flat_map(|interface| &mut interface.functions),
    ) {
        if let Some(Some(docs)) = documentation.get(&function.name) {
            function.documentation = Some(docs.clone());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use husk_package::{
        LockedCrateExtension, LockedExtension, PackageLock, installed_extension_path,
        vendored_extension_path,
    };
    use husk_types::{FunctionDescriptor, TypeDescriptor, Version};
    use serde_json::json;

    use super::*;

    const RESOURCE_COMPONENT: &str = include_str!("../../husk-wasm/tests/fixtures/resource.wat");

    #[test]
    fn stub_paths_are_digest_scoped_and_workspace_local() {
        let root = Path::new("/workspace");
        assert_eq!(
            dependency_stub_path(root, "abc123", "serde_json"),
            root.join(".husk/lsp/abc123/serde_json.hk")
        );
    }

    #[test]
    fn indexes_a_locked_crate_adapter_into_a_typed_navigation_stub() {
        let package = tempfile::tempdir().expect("create package fixture");
        let root = package.path();
        fs::create_dir(root.join("src")).expect("create source directory");
        fs::write(root.join("src/main.hk"), "fn main() {}\n").expect("write package source");
        fs::write(
            root.join("Husk.toml"),
            "schema_version = 1\n\
             [package]\n\
             name = \"fixture\"\n\
             version = \"0.1.0\"\n\
             entry = \"src/main.hk\"\n\n\
             [extensions.resource-fixture]\n\
             crate = \"resource-fixture\"\n\
             version = \"=1.0.0\"\n",
        )
        .expect("write package manifest");

        let digest = hex_digest(RESOURCE_COMPONENT.as_bytes());
        let source = installed_extension_path(&digest);
        let bundle = root.join(&source);
        fs::create_dir_all(&bundle).expect("create installed extension");
        fs::write(
            bundle.join("extension.toml"),
            "schema_version = 1\n\
             name = \"resource-fixture\"\n\
             version = \"1.0.0\"\n\
             module = \"resource_fixture\"\n\
             artifact = \"component.wasm\"\n\
             world = \"fixture:resource/factory\"\n\
             minimum_husk = \"0.1.0\"\n",
        )
        .expect("write extension manifest");
        fs::write(bundle.join("component.wasm"), RESOURCE_COMPONENT)
            .expect("write component fixture");

        let mut lock = PackageLock::empty("fixture".to_string(), Version::new(0, 1, 0));
        lock.extensions = BTreeMap::from([(
            "resource-fixture".to_string(),
            LockedExtension {
                module: "resource_fixture".to_string(),
                version: Version::new(1, 0, 0),
                source,
                sha256: digest.clone(),
                crate_source: Some(LockedCrateExtension {
                    package: "resource-fixture".to_string(),
                    version: Version::new(1, 0, 0),
                    requirement: "=1.0.0".to_string(),
                    features: Vec::new(),
                    default_features: true,
                    include: Vec::new(),
                    specializations: Vec::new(),
                    checksum: Some("fixture-checksum".to_string()),
                }),
                artifact: Some(vendored_extension_path(&digest)),
                report_sha256: None,
            },
        )]);
        fs::write(
            root.join("Husk.lock"),
            lock.to_toml().expect("serialize package lock"),
        )
        .expect("write package lock");

        let mut cache = DependencyCache::default();
        let index = index_dependencies(root, &mut cache);

        assert!(index.diagnostics.is_empty(), "{:?}", index.diagnostics);
        assert_eq!(index.modules.len(), 1);
        assert_eq!(index.modules[0].name.as_str(), "resource_fixture");
        assert_eq!(index.stubs.len(), 1);
        assert!(
            index.stubs[0].0.starts_with(
                root.canonicalize()
                    .expect("canonical package")
                    .join(".husk/lsp")
            )
        );
        assert!(index.stubs[0].1.contains("mod global resource_fixture"));
        assert!(index.stubs[0].1.contains("fn new_item"));
        let mut workspace =
            husk_analysis::Workspace::open(root, husk_semantic::SemanticProfile::Native).unwrap();
        let stub = index.stubs[0].0.clone();
        workspace
            .refresh_dependencies(index.modules, index.stubs)
            .unwrap();
        assert!(workspace.document(&stub).is_some());
        let main = root.join("src/main.hk");
        workspace.update(&main, 0, "fn edited() {}").unwrap();
        let manifest = bundle.join("extension.toml");
        let original = fs::read_to_string(&manifest).unwrap();
        fs::write(&manifest, original.replace("0.1.0", "99.0.0")).unwrap();
        let index = index_dependencies(root, &mut cache);
        assert!(index.modules.is_empty());
        assert!(!index.diagnostics.is_empty());
        workspace
            .refresh_dependencies(index.modules, index.stubs)
            .unwrap();
        assert!(workspace.document(&stub).is_none());
        assert!(workspace.symbol_named("edited").is_some());
        fs::write(&manifest, original).unwrap();
        let index = index_dependencies(root, &mut cache);
        assert_eq!(index.modules.len(), 1);
    }

    #[test]
    fn adapter_report_documentation_is_preserved_in_generated_stubs() {
        let mut descriptor = ModuleDescriptor::new(
            "sample",
            Version::new(1, 0, 0),
            vec![
                FunctionDescriptor::new("parse_value", Vec::new(), TypeDescriptor::String)
                    .expect("create function descriptor"),
            ],
            Vec::new(),
        )
        .expect("create module descriptor");
        let report = serde_json::to_vec(&json!({
            "items": [{
                "documentation": "Parse one value.\n\nReturns owned data.",
                "wit": {
                    "owner_resource": null,
                    "declaration": "parse-value: func() -> string;"
                }
            }]
        }))
        .expect("serialize adapter report");

        enrich_documentation(&mut descriptor, &report).expect("enrich descriptor");
        let declaration = module_declaration_source(&descriptor).expect("render declaration");

        assert!(declaration.contains("/// Parse one value."));
        assert!(declaration.contains("/// Returns owned data."));
        assert!(declaration.contains("fn parse_value"));
    }

    #[cfg(unix)]
    #[test]
    fn generated_stub_rejects_a_symlinked_cache_directory() {
        use std::os::unix::fs::symlink;

        let package = tempfile::tempdir().expect("create package");
        let outside = tempfile::tempdir().expect("create outside directory");
        symlink(outside.path(), package.path().join(".husk")).expect("create cache symlink");
        let stub = package.path().join(".husk/lsp/digest/module.hk");

        let error = write_stub(package.path(), &stub, "fn hidden() {}")
            .expect_err("symlink must be rejected");

        assert!(error.to_string().contains("regular directory"), "{error:#}");
        assert!(!outside.path().join("lsp/digest/module.hk").exists());
    }
}
