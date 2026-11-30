use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::Context;
use husk::{ExtensionSource, LOCK_FILE, PackageLimits, ResolvedPackage};
use husk_package::{read_manifest, read_package_lock};

pub(crate) struct InstallOptions {
    pub(crate) locked: bool,
    pub(crate) offline: bool,
}

#[derive(Debug)]
pub(crate) struct InstallOutput {
    pub(crate) extension_count: usize,
}

pub(crate) fn install(
    manifest_path: &Path,
    options: &InstallOptions,
) -> anyhow::Result<InstallOutput> {
    let root = manifest_path
        .parent()
        .context("Husk.toml has no package directory")?;
    crate::publication::transaction(root, |tx| {
        let limits = PackageLimits::default();
        let manifest = read_manifest(manifest_path, limits.max_manifest_bytes)?;
        let lock_path = root.join(LOCK_FILE);
        let lock = read_package_lock(&lock_path, limits.max_lock_bytes).with_context(|| {
            let mode = if options.locked { "locked " } else { "" };
            format!("read {mode}package file `{}`", lock_path.display())
        })?;
        lock.validate_manifest(&manifest)
            .context("verify Husk.toml against Husk.lock")?;

        // Version 1 installs only content-addressed vendored artifacts. The flag is
        // accepted now so the CLI contract does not change when registry fetching
        // is added; this path never accesses the network in either mode.
        let _offline = options.offline;
        let husk_directory = root.join(".husk");
        tx.directory(&husk_directory)?;
        let staging = tempfile::Builder::new()
            .prefix(".extensions-install-")
            .tempdir_in(&husk_directory)
            .context("create extension installation staging directory")?;
        let staged_extensions = staging.path().join("extensions");
        fs::create_dir(&staged_extensions).context("create staged extension directory")?;

        let mut extension_count = 0;
        for (name, declaration) in &manifest.extensions {
            if !matches!(declaration, ExtensionSource::Crate(_)) {
                continue;
            }
            let locked = lock
                .extensions
                .get(name)
                .context("validated lock omitted a crate extension")?;
            let artifact = locked
                .artifact
                .as_ref()
                .context("validated crate extension omitted its artifact")?;
            let bundle = locked.verified_bundle(root, name, artifact)?;
            let report = locked.verified_report(bundle.root(), name)?;
            let relative = PathBuf::from(format!("{}.huskext", locked.sha256));
            let destination = staged_extensions.join(&relative);
            bundle.write_to(&destination)?;
            if let Some(report) = report {
                crate::publication::write_new_file(
                    &destination.join("husk-adapter.json"),
                    &report,
                )?;
            }
            extension_count += 1;
        }

        tx.replace_directory(&staged_extensions, &husk_directory.join("extensions"))?;
        let package = ResolvedPackage::open(manifest_path, PackageLimits::default())
            .context("open installed Husk package")?;
        package
            .enforce_lock()
            .context("verify installed Husk.lock")?;
        Ok(InstallOutput { extension_count })
    })
}
