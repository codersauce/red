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
    fs::create_dir_all(directory)?;
    let staging = tempfile::tempdir_in(directory)?;
    let mut moves = Vec::new();
    for (i, (rel, bytes)) in files.enumerate() {
        for parent in rel.ancestors() {
            ensure!(
                !directory.join(parent).is_symlink(),
                "cannot replace symlink {}",
                parent.display()
            );
        }
        let dest = directory.join(rel);
        ensure!(
            !dest.exists() || force && dest.is_file(),
            "{} exists; use --eject-force to overwrite",
            dest.display()
        );
        fs::create_dir_all(dest.parent().unwrap())?;
        let staged = staging.path().join(format!("new-{i}"));
        fs::write(&staged, bytes)?;
        moves.push((dest, staged, staging.path().join(format!("old-{i}"))));
    }
    let result = (|| -> Result<()> {
        for (dest, staged, backup) in &moves {
            if dest.exists() {
                ensure!(force, "{} already exists", dest.display());
                fs::rename(dest, backup)?;
            }
            fs::rename(staged, dest)?;
        }
        Ok(())
    })();
    if result.is_err() {
        for (dest, staged, backup) in moves.iter().rev() {
            if !staged.exists() {
                fs::remove_file(dest)?;
            }
            if backup.exists() {
                fs::rename(backup, dest)?;
            }
        }
    }
    result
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
