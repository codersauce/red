use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::{
    publication::{
        self, MAX_ADAPTER_REPORT_BYTES, Publication, hex_digest, read_optional_regular_file,
    },
    toml_string,
};
use anyhow::Context;
use husk::{
    CrateExtensionSource, LOCK_FILE, LockedCrateExtension, LockedExtension, PackageLimits,
    PackageManifest, ResolvedPackage, installed_extension_path, vendored_extension_path,
};
use husk_extension::{BundleLimits, ExtensionBundle};
use semver::Version;
use toml_edit::{DocumentMut, Item, Table, value};

pub(crate) struct AdapterIdentity {
    pub(crate) name: String,
    pub(crate) version: Version,
    pub(crate) module: String,
    pub(crate) world: String,
}

pub(crate) struct AdapterSource {
    pub(crate) declaration: CrateExtensionSource,
    pub(crate) checksum: Option<String>,
}

#[derive(Debug)]
pub(crate) struct InstallOutput {
    pub(crate) bundle: PathBuf,
    pub(crate) digest: String,
}

pub(crate) fn install(
    manifest_path: &Path,
    identity: &AdapterIdentity,
    component: &[u8],
    report: &[u8],
    source: &AdapterSource,
    locked: bool,
) -> anyhow::Result<InstallOutput> {
    anyhow::ensure!(
        report.len() as u64 <= MAX_ADAPTER_REPORT_BYTES,
        "adapter selection report exceeds the 16 MiB install limit"
    );
    let root = manifest_path
        .parent()
        .context("Husk.toml has no package directory")?;
    publication::transaction(root, |transaction| {
        let package = ResolvedPackage::open(manifest_path, PackageLimits::default())
            .with_context(|| format!("open Husk package `{}`", manifest_path.display()))?;
        if locked {
            package
                .enforce_lock()
                .context("verify existing Husk.lock before installation")?;
        }
        anyhow::ensure!(
            !package.manifest.extensions.contains_key(&identity.name),
            "package already declares extension `{}`",
            identity.name
        );

        let digest = hex_digest(component);
        let relative_bundle = installed_extension_path(&digest);
        let vendored_bundle = vendored_extension_path(&digest);
        let original_manifest = read_optional_regular_file(&package.manifest_path)?
            .context("missing package manifest")?;
        let updated_manifest = updated_manifest_source(
            std::str::from_utf8(&original_manifest)?,
            &identity.name,
            &source.declaration,
        )?;
        PackageManifest::parse(&updated_manifest).context("validate updated Husk.toml")?;

        let mut updated_lock = package.lock.clone();
        let replaced = updated_lock.extensions.insert(
            identity.name.clone(),
            LockedExtension {
                module: identity.module.clone(),
                version: identity.version.clone(),
                source: relative_bundle.clone(),
                sha256: digest.clone(),
                report_sha256: Some(hex_digest(report)),
                crate_source: Some(LockedCrateExtension {
                    package: source.declaration.package.clone(),
                    version: identity.version.clone(),
                    requirement: source.declaration.version.clone(),
                    features: source.declaration.features.clone(),
                    default_features: source.declaration.default_features,
                    include: source.declaration.include.clone(),
                    specializations: source.declaration.specializations.clone(),
                    checksum: source.checksum.clone(),
                }),
                artifact: Some(vendored_bundle.clone()),
            },
        );
        anyhow::ensure!(
            replaced.is_none(),
            "package lock already contains extension `{}`",
            identity.name
        );
        let updated_lock = updated_lock
            .to_toml()
            .context("serialize updated Husk.lock")?;
        anyhow::ensure!(!locked, "`--locked` prevented Husk.lock from changing");

        let lock_path = package.root.join(LOCK_FILE);
        let original_lock = read_optional_regular_file(&lock_path)?;
        let vendor = package.root.join("vendor");
        let extensions = package.root.join(".husk");
        for (parent, bundle) in [(&vendor, &vendored_bundle), (&extensions, &relative_bundle)] {
            let destination = package.root.join(bundle);
            let directory = destination.parent().context("missing bundle parent")?;
            transaction.directory(parent)?;
            transaction.directory(directory)?;
            publish_bundle(
                transaction,
                directory,
                &destination,
                identity,
                component,
                report,
                &digest,
            )?;
        }
        transaction.write(&lock_path, original_lock, updated_lock.as_bytes())?;
        transaction.write(
            &package.manifest_path,
            Some(original_manifest),
            updated_manifest.as_bytes(),
        )?;
        let installed = ResolvedPackage::open(&package.manifest_path, PackageLimits::default())
            .context("validate installed Husk package")?;
        installed
            .enforce_lock()
            .context("validate installed Husk.lock")?;

        Ok(InstallOutput {
            bundle: relative_bundle,
            digest,
        })
    })
}

fn updated_manifest_source(
    manifest_source: &str,
    name: &str,
    source: &CrateExtensionSource,
) -> anyhow::Result<String> {
    let mut document = manifest_source
        .parse::<DocumentMut>()
        .context("parse Husk.toml for editing")?;
    if !document.contains_key("extensions") {
        document.insert("extensions", Item::Table(Table::new()));
    }
    let extensions = document["extensions"]
        .as_table_mut()
        .context("Husk.toml `extensions` value is not a table")?;
    anyhow::ensure!(
        !extensions.contains_key(name),
        "package already declares extension `{name}`"
    );
    let mut extension = Table::new();
    extension.insert("crate", value(&source.package));
    extension.insert("version", value(&source.version));
    if !source.features.is_empty() {
        let features = source
            .features
            .iter()
            .cloned()
            .map(toml_edit::Value::from)
            .collect::<toml_edit::Array>();
        extension.insert("features", value(features));
    }
    if !source.default_features {
        extension.insert("default_features", value(false));
    }
    if !source.include.is_empty() {
        let include = source
            .include
            .iter()
            .cloned()
            .map(toml_edit::Value::from)
            .collect::<toml_edit::Array>();
        extension.insert("include", value(include));
    }
    if !source.specializations.is_empty() {
        let specializations = source
            .specializations
            .iter()
            .cloned()
            .map(toml_edit::Value::from)
            .collect::<toml_edit::Array>();
        extension.insert("specializations", value(specializations));
    }
    extensions.insert(name, Item::Table(extension));
    Ok(document.to_string())
}

fn publish_bundle(
    transaction: &mut Publication,
    parent: &Path,
    destination: &Path,
    identity: &AdapterIdentity,
    component: &[u8],
    report: &[u8],
    expected_digest: &str,
) -> anyhow::Result<()> {
    if destination.exists() {
        let existing = ExtensionBundle::open(destination, BundleLimits::default())
            .with_context(|| format!("validate installed bundle `{}`", destination.display()))?;
        anyhow::ensure!(
            existing.digest().to_string() == expected_digest
                && existing.manifest().name == identity.name
                && existing.manifest().version == identity.version
                && existing.module().as_str() == identity.module
                && existing.manifest().world == identity.world
                && publication::read_adapter_report(&destination.join("husk-adapter.json"))
                    .is_ok_and(|existing| existing == report),
            "digest-addressed bundle `{}` does not match the adapter being installed",
            destination.display()
        );
        return Ok(());
    }

    let staging = tempfile::Builder::new()
        .prefix(".husk-install-")
        .tempdir_in(parent)
        .with_context(|| format!("create adapter staging directory in `{}`", parent.display()))?;
    let manifest = extension_manifest(identity);
    fs::write(staging.path().join("extension.toml"), manifest)
        .context("write staged extension manifest")?;
    fs::write(staging.path().join("component.wasm"), component)
        .context("write staged extension component")?;
    fs::write(staging.path().join("husk-adapter.json"), report)
        .context("write staged adapter selection report")?;
    let staged = ExtensionBundle::open(staging.path(), BundleLimits::default())
        .context("validate staged extension bundle")?;
    anyhow::ensure!(
        staged.digest().to_string() == expected_digest,
        "staged extension digest changed before publication"
    );
    transaction.publish_bundle(staging.path(), destination)
}

fn extension_manifest(identity: &AdapterIdentity) -> String {
    format!(
        "schema_version = 1\n\
         name = {}\n\
         version = {}\n\
         module = {}\n\
         artifact = \"component.wasm\"\n\
         world = {}\n\
         minimum_husk = {}\n\n\
         [capabilities]\n\
         requested = []\n",
        toml_string(&identity.name),
        toml_string(&identity.version.to_string()),
        toml_string(&identity.module),
        toml_string(&identity.world),
        toml_string(env!("CARGO_PKG_VERSION")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package() -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        fs::create_dir(directory.path().join("src")).unwrap();
        fs::write(
            directory.path().join("Husk.toml"),
            "# keep this comment\n\
             schema_version = 1\n\n\
             [package]\n\
             name = \"example\"\n\
             version = \"0.1.0\"\n\
             entry = \"src/main.hk\"\n",
        )
        .unwrap();
        fs::write(directory.path().join("src/main.hk"), "fn main() {}\n").unwrap();
        directory
    }

    fn identity() -> AdapterIdentity {
        AdapterIdentity {
            name: "sample-crate".to_string(),
            version: Version::new(1, 2, 3),
            module: "sample_crate".to_string(),
            world: "husk:sample-crate/sample-crate-adapter@1.2.3".to_string(),
        }
    }

    fn source() -> AdapterSource {
        AdapterSource {
            declaration: CrateExtensionSource {
                package: "sample-crate".to_string(),
                version: "^1.2".to_string(),
                features: vec!["fast".to_string()],
                default_features: false,
                include: vec!["sample_crate::run".to_string()],
                specializations: vec!["sample_crate::run<sample_crate::Payload>".to_string()],
            },
            checksum: Some("crate-checksum".to_string()),
        }
    }

    #[test]
    fn installs_digest_addressed_bundle_and_updates_package_files() {
        let directory = package();
        let component = b"verified component";

        let installed = install(
            &directory.path().join("Husk.toml"),
            &identity(),
            component,
            b"{\"selection\":\"automatic\"}\n",
            &source(),
            false,
        )
        .unwrap();

        assert!(directory.path().join(&installed.bundle).is_dir());
        assert_eq!(installed.digest, hex_digest(component));
        let manifest = fs::read_to_string(directory.path().join("Husk.toml")).unwrap();
        assert!(manifest.starts_with("# keep this comment\n"), "{manifest}");
        assert!(manifest.contains("[extensions.sample-crate]"), "{manifest}");
        assert!(manifest.contains("crate = \"sample-crate\""), "{manifest}");
        assert!(manifest.contains("version = \"^1.2\""), "{manifest}");
        assert!(
            manifest.contains("sample_crate::run<sample_crate::Payload>"),
            "{manifest}"
        );
        assert!(!manifest.contains(&installed.digest), "{manifest}");
        assert!(
            directory
                .path()
                .join("vendor/husk")
                .join(format!("{}.huskext", installed.digest))
                .is_dir()
        );
        let lock = fs::read_to_string(directory.path().join("Husk.lock")).unwrap();
        assert!(lock.contains("[extensions.sample-crate]"), "{lock}");
        assert!(lock.contains(&installed.digest), "{lock}");
        assert!(lock.contains("report_sha256"), "{lock}");
        assert!(
            lock.contains("sample_crate::run<sample_crate::Payload>"),
            "{lock}"
        );
        let package =
            ResolvedPackage::open(directory.path().join("Husk.toml"), PackageLimits::default())
                .unwrap();
        package.enforce_lock().unwrap();
    }

    #[test]
    fn locked_add_rejects_changes_without_creating_install_state() {
        let directory = package();
        let package =
            ResolvedPackage::open(directory.path().join("Husk.toml"), PackageLimits::default())
                .unwrap();
        package.write_lock().unwrap();
        let original_manifest = fs::read(directory.path().join("Husk.toml")).unwrap();
        let original_lock = fs::read(directory.path().join("Husk.lock")).unwrap();

        let error = install(
            &directory.path().join("Husk.toml"),
            &identity(),
            b"verified component",
            b"{}\n",
            &source(),
            true,
        )
        .unwrap_err();

        assert!(error.to_string().contains("--locked"), "{error:#}");
        assert_eq!(
            fs::read(directory.path().join("Husk.toml")).unwrap(),
            original_manifest
        );
        assert_eq!(
            fs::read(directory.path().join("Husk.lock")).unwrap(),
            original_lock
        );
        assert!(!directory.path().join(".husk").exists());
    }

    #[test]
    fn vendored_bundle_reinstalls_after_the_project_state_is_removed() {
        let directory = package();
        let installed = install(
            &directory.path().join("Husk.toml"),
            &identity(),
            b"verified component",
            b"{}\n",
            &source(),
            false,
        )
        .unwrap();
        fs::write(
            directory.path().join(".husk/extensions/stale.huskext"),
            "stale",
        )
        .unwrap();
        fs::remove_dir_all(directory.path().join(&installed.bundle)).unwrap();

        let restored = crate::package_install::install(
            &directory.path().join("Husk.toml"),
            &crate::package_install::InstallOptions {
                locked: true,
                offline: true,
            },
        )
        .unwrap();

        assert_eq!(restored.extension_count, 1);
        assert!(directory.path().join(&installed.bundle).is_dir());
        assert!(
            !directory
                .path()
                .join(".husk/extensions/stale.huskext")
                .exists()
        );
        let package =
            ResolvedPackage::open(directory.path().join("Husk.toml"), PackageLimits::default())
                .unwrap();
        package.enforce_lock().unwrap();
    }

    #[test]
    fn install_rejects_a_tampered_vendor_without_replacing_working_state() {
        let directory = package();
        let installed = install(
            &directory.path().join("Husk.toml"),
            &identity(),
            b"verified component",
            b"{}\n",
            &source(),
            false,
        )
        .unwrap();
        let original_component = fs::read(
            directory
                .path()
                .join(&installed.bundle)
                .join("component.wasm"),
        )
        .unwrap();
        let vendor = directory
            .path()
            .join("vendor/husk")
            .join(format!("{}.huskext/component.wasm", installed.digest));
        fs::write(vendor, b"tampered").unwrap();

        let error = crate::package_install::install(
            &directory.path().join("Husk.toml"),
            &crate::package_install::InstallOptions {
                locked: true,
                offline: true,
            },
        )
        .unwrap_err();

        assert!(error.to_string().contains("digest"), "{error:#}");
        assert_eq!(
            fs::read(
                directory
                    .path()
                    .join(&installed.bundle)
                    .join("component.wasm")
            )
            .unwrap(),
            original_component
        );
    }

    #[test]
    fn install_rejects_a_tampered_adapter_report_without_replacing_working_state() {
        let directory = package();
        let installed = install(
            &directory.path().join("Husk.toml"),
            &identity(),
            b"verified component",
            b"{\"selection\":\"automatic\"}\n",
            &source(),
            false,
        )
        .unwrap();
        let installed_report_path = directory
            .path()
            .join(&installed.bundle)
            .join("husk-adapter.json");
        let original_report = fs::read(&installed_report_path).unwrap();
        let vendored_report = directory
            .path()
            .join("vendor/husk")
            .join(format!("{}.huskext/husk-adapter.json", installed.digest));
        fs::write(vendored_report, b"{\"selection\":\"tampered\"}\n").unwrap();

        let error = crate::package_install::install(
            &directory.path().join("Husk.toml"),
            &crate::package_install::InstallOptions {
                locked: true,
                offline: true,
            },
        )
        .unwrap_err();

        assert!(
            error.to_string().contains("adapter selection report"),
            "{error:#}"
        );
        assert_eq!(fs::read(installed_report_path).unwrap(), original_report);
    }

    #[test]
    fn package_file_publication_rolls_manifest_back_when_lock_fails() {
        let directory = tempfile::tempdir().unwrap();
        let manifest = directory.path().join("Husk.toml");
        let invalid_lock = directory.path().join("Husk.lock");
        fs::write(&manifest, b"original manifest").unwrap();
        fs::create_dir(&invalid_lock).unwrap();

        let error = publication::transaction(directory.path(), |tx| {
            tx.write(
                &manifest,
                Some(b"original manifest".to_vec()),
                b"updated manifest",
            )?;
            tx.write(&invalid_lock, None, b"updated lock")
        })
        .unwrap_err();
        assert!(error.to_string().contains("publish"), "{error:#}");
        assert_eq!(fs::read(&manifest).unwrap(), b"original manifest");
        assert!(invalid_lock.is_dir());
    }
}
