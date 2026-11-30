//! Eject a Lua entry and its module closure. Prepare the files before
//! replacing a user file, and restore previous contents on a failed rename.
use super::*;
use anyhow::{ensure, Context, Result};

fn embedded(dir: &Dir<'_>, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
    for file in dir.files() {
        if file.path().extension().is_some_and(|ext| ext == "lua") {
            out.insert(file.path().to_owned(), file.contents().to_owned());
        }
    }
    for sub in dir.dirs() {
        embedded(sub, out);
    }
}

fn collect(base: &Path, relative: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) -> Result<()> {
    let path = base.join(relative);
    ensure!(
        !path.is_symlink(),
        "cannot eject a symlink: {}",
        path.display()
    );
    if path.is_dir() {
        for child in fs::read_dir(path)? {
            collect(base, &relative.join(child?.file_name()), out)?;
        }
    } else if path.extension().is_some_and(|ext| ext == "lua") {
        out.insert(relative.to_owned(), fs::read(path)?);
    }
    Ok(())
}

pub(super) fn eject_lua(source: &ResolvedRuntimeAsset, target: &Path, force: bool) -> Result<()> {
    let directory = target.parent().context("missing plugins directory")?;
    let entry = PathBuf::from(&source.file);
    let modules = entry.with_extension("");
    let mut files = BTreeMap::new();
    if let Some(path) = &source.path {
        let base = path.parent().context("plugin has no parent")?;
        if base.join(&modules).exists() {
            collect(base, &modules, &mut files)?;
        }
    } else if let Some(dir) = PLUGINS.get_dir(&modules) {
        embedded(dir, &mut files);
    }
    // Publish the entrypoint last.
    let files = files
        .into_iter()
        .chain([(entry, source.read_to_string()?.into_bytes())]);
    use husk_package::publication;

    fs::create_dir_all(directory)?;
    publication::transaction(directory, |tx| {
        for (relative, contents) in files {
            let mut path = directory.to_path_buf();
            for component in relative.parent().unwrap().components() {
                path.push(component);
                tx.directory(&path)?;
            }
            path.push(relative.file_name().unwrap());
            let original = publication::read_optional_regular_file(&path)?;
            ensure!(
                force || original.is_none(),
                "{} exists; use --eject-force to overwrite",
                path.display()
            );
            tx.write(&path, original, &contents)?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_override_wins_and_old_bare_name_ejects_lua_with_modules() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("plugins")).unwrap();
        let old = dir.path().join("plugins/git.hk");
        fs::write(&old, "custom").unwrap();
        assert_eq!(
            resolve_plugin("git.lua", dir.path()).unwrap().path,
            Some(old.clone())
        );
        let list = list_runtime_assets(RuntimeAssetKind::Plugin, dir.path()).unwrap();
        let winner = list.iter().find(|f| f.file == "git.hk").unwrap();
        assert_eq!(winner.source, RuntimeAssetSource::User);
        assert!(winner.shadows.contains(&RuntimeAssetSource::Embedded));
        assert!(!list.iter().any(|f| f.file == "git.lua"));
        fs::remove_file(old).unwrap();
        let entry = eject_runtime_asset("plugins/git.hk", dir.path(), false).unwrap();
        assert!(entry.ends_with("git.lua"));
        assert!(dir.path().join("plugins/git/status.lua").is_file());
        assert!(eject_runtime_asset("plugins/git.hk", dir.path(), false).is_err());
    }
}
