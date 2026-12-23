//! Publication of generated package files. A directory claim serializes
//! writers while a journal reverses completed operations on failure.

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// Lowercase SHA-256 digest of these bytes.
pub(crate) fn hex_digest(bytes: &[u8]) -> String {
    digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// A process-scoped claim on a publication directory.
pub(crate) struct Claim {
    _file: File,
}

impl Claim {
    pub(crate) fn acquire(root: &Path) -> Result<Self> {
        let root = if root.as_os_str().is_empty() {
            Path::new(".")
        } else {
            root
        };
        let acquire = || -> io::Result<File> {
            #[cfg(not(windows))]
            {
                let file = File::open(root)?;
                file.try_lock()?;
                Ok(file)
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE;
                // Windows cannot flock a directory. The OS removes this
                // exclusive file when the owning handle closes, even at exit.
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .share_mode(0)
                    .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
                    .open(root.join(".husk-publish.lock"))
            }
        };
        acquire().map(|_file| Claim { _file }).with_context(|| {
            format!(
                "claim package directory `{}` for publication",
                root.display()
            )
        })
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        #[cfg(not(windows))]
        let _ = self._file.unlock();
    }
}

enum Undo {
    File {
        path: PathBuf,
        original: Option<Vec<u8>>,
        written: [u8; 32],
    },
    Directory(PathBuf),
    Bundle(PathBuf),
    NewFile(PathBuf),
    Restore {
        path: PathBuf,
        backup: tempfile::TempDir,
    },
}

impl Undo {
    fn apply(&self) -> Result<()> {
        match self {
            Self::Restore { path, backup } => fs::rename(backup.path().join("previous"), path)
                .with_context(|| format!("restore `{}`", path.display())),
            Self::NewFile(path) => {
                fs::remove_file(path).with_context(|| format!("remove `{}`", path.display()))
            }
            Self::Directory(path) => {
                fs::remove_dir(path).with_context(|| format!("remove `{}`", path.display()))
            }
            Self::Bundle(path) => fs::remove_dir_all(path)
                .with_context(|| format!("remove bundle `{}`", path.display())),
            Self::File {
                path,
                original,
                written,
            } => {
                let current = read_optional_regular_file(path)?;
                let Some(current) = current else {
                    if original.is_none() {
                        return Ok(());
                    }
                    anyhow::bail!("`{}` was removed after publication", path.display());
                };
                anyhow::ensure!(
                    digest(&current) == *written,
                    "`{}` changed after publication",
                    path.display()
                );
                if let Some(original) = original {
                    publish_file(path, original, true)
                } else {
                    fs::remove_file(path).with_context(|| format!("remove `{}`", path.display()))
                }
            }
        }
    }
}

pub(crate) struct Publication {
    changes: Vec<Undo>,
}

/// Serialize cooperating writers and revert successful changes on an error.
/// The closure is responsible for selecting paths belonging to its package.
pub(crate) fn transaction<T>(
    root: &Path,
    apply: impl FnOnce(&mut Publication) -> Result<T>,
) -> Result<T> {
    let _claim = Claim::acquire(root)?;
    run(apply)
}

fn run<T>(apply: impl FnOnce(&mut Publication) -> Result<T>) -> Result<T> {
    let mut publication = Publication {
        changes: Vec::new(),
    };
    match apply(&mut publication) {
        Ok(result) => {
            publication.commit()?;
            Ok(result)
        }
        Err(error) => {
            if let Err(rollback) = publication.rollback() {
                anyhow::bail!("{error:#}; {rollback:#}");
            }
            Err(error)
        }
    }
}

impl Drop for Publication {
    fn drop(&mut self) {
        // Also restore completed changes during unwinding.
        let _ = self.rollback();
    }
}

impl Publication {
    fn commit(&mut self) -> Result<()> {
        let mut errors = Vec::new();
        for undo in self.changes.drain(..) {
            if let Undo::Restore { backup, .. } = undo {
                let path = backup.path().to_owned();
                if let Err(e) = backup.close() {
                    errors.push(format!("{} ({e})", path.display()));
                }
            }
        }
        anyhow::ensure!(
            errors.is_empty(),
            "publication committed, failed to clean up {}",
            errors.join(", ")
        );
        Ok(())
    }

    fn rollback(&mut self) -> Result<()> {
        while let Some(change) = self.changes.last() {
            if let Err(rollback) = change.apply() {
                // Preserve earlier publications that may still be referenced
                // and identify the recoverable originals for the caller.
                let mut retained = String::new();
                for undo in self.changes.drain(..) {
                    if let Undo::Restore { path, backup } = undo {
                        let saved = backup.keep().join("previous");
                        retained.push_str(&format!(
                            ". Previous `{}` saved in `{}`",
                            path.display(),
                            saved.display()
                        ));
                    }
                }
                anyhow::bail!("package rollback failed: {rollback:#}{retained}");
            }
            self.changes.pop();
        }
        Ok(())
    }

    pub(crate) fn directory(&mut self, path: &Path) -> Result<()> {
        if ensure_directory(path)? {
            self.changes.push(Undo::Directory(path.to_owned()));
        }
        Ok(())
    }

    /// Move a managed directory aside until validation succeeds.
    pub(crate) fn retire_directory(&mut self, path: &Path) -> Result<()> {
        let Some(metadata) = metadata_if_present(path)? else {
            return Ok(());
        };
        anyhow::ensure!(
            metadata.is_dir(),
            "installation path `{}` is not a regular directory",
            path.display()
        );
        let backup = backup_sibling(path)?;
        fs::rename(path, backup.path().join("previous"))
            .with_context(|| format!("back up `{}`", path.display()))?;
        self.changes.push(Undo::Restore {
            path: path.into(),
            backup,
        });
        Ok(())
    }

    pub(crate) fn replace_directory(&mut self, staged: &Path, destination: &Path) -> Result<()> {
        self.retire_directory(destination)?;
        self.publish_bundle(staged, destination)
    }

    /// Publish a prepared artifact without a missing-file interval. Keep a
    /// sibling backup until the rest of the package passes validation.
    pub(crate) fn install_artifact(
        &mut self,
        staged: tempfile::TempPath,
        path: &Path,
    ) -> Result<()> {
        let undo = match metadata_if_present(path)? {
            Some(metadata) => {
                anyhow::ensure!(
                    metadata.is_file(),
                    "artifact `{}` is not a regular file",
                    path.display()
                );
                let backup = backup_sibling(path)?;
                let previous = backup.path().join("previous");
                if fs::hard_link(path, &previous).is_err() {
                    fs::copy(path, &previous)?;
                }
                Undo::Restore {
                    path: path.into(),
                    backup,
                }
            }
            None => Undo::NewFile(path.into()),
        };
        if matches!(undo, Undo::NewFile(_)) {
            staged.persist_noclobber(path)
        } else {
            staged.persist(path)
        }
        .map_err(|e| e.error)
        .with_context(|| format!("publish `{}`", path.display()))?;
        self.changes.push(undo);
        Ok(())
    }

    pub(crate) fn publish_bundle(&mut self, staged: &Path, destination: &Path) -> Result<()> {
        anyhow::ensure!(
            metadata_if_present(destination)?.is_none(),
            "destination `{}` already exists",
            destination.display()
        );
        fs::rename(staged, destination)
            .with_context(|| format!("publish bundle `{}`", destination.display()))?;
        self.changes.push(Undo::Bundle(destination.to_owned()));
        Ok(())
    }

    pub(crate) fn write(
        &mut self,
        path: &Path,
        original: Option<Vec<u8>>,
        contents: &[u8],
    ) -> Result<()> {
        if let Some(expected) = &original {
            anyhow::ensure!(
                read_optional_regular_file(path)?.as_ref() == Some(expected),
                "`{}` changed before publication",
                path.display()
            );
            if expected == contents {
                return Ok(());
            }
        }
        publish_file(path, contents, original.is_some())?;
        self.changes.push(Undo::File {
            path: path.to_owned(),
            original,
            written: digest(contents),
        });
        Ok(())
    }
}

pub(crate) fn publish_file(path: &Path, contents: &[u8], replace: bool) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent)
        .with_context(|| format!("stage `{}`", path.display()))?;
    tmp.write_all(contents)
        .with_context(|| format!("write `{}`", path.display()))?;
    if replace {
        let permissions = fs::symlink_metadata(path)?.permissions();
        tmp.as_file().set_permissions(permissions)?;
    }
    tmp.as_file()
        .sync_all()
        .with_context(|| format!("sync `{}`", path.display()))?;
    if replace {
        tmp.persist(path)
    } else {
        tmp.persist_noclobber(path)
    }
    .map_err(|e| e.error)
    .with_context(|| format!("publish `{}`", path.display()))?;
    Ok(())
}

/// Publish a regenerable cache file, avoiding a write for identical contents.
pub(crate) fn write_generated_file(path: &Path, contents: &[u8]) -> Result<()> {
    let Some(metadata) = metadata_if_present(path)? else {
        if let Err(e) = publish_file(path, contents, false) {
            if !e
                .downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::AlreadyExists)
            {
                return Err(e);
            }
        } else {
            return Ok(());
        }
        return replace_generated_file(path, contents, fs::symlink_metadata(path)?);
    };
    replace_generated_file(path, contents, metadata)
}

fn replace_generated_file(path: &Path, contents: &[u8], metadata: fs::Metadata) -> Result<()> {
    anyhow::ensure!(
        metadata.is_file(),
        "output `{}` is not a regular file",
        path.display()
    );
    if metadata.len() == contents.len() as u64
        && read_bounded(path, metadata.len()).is_ok_and(|v| v == contents)
    {
        return Ok(());
    }
    publish_file(path, contents, true)
}

pub(crate) fn ensure_directory(path: &Path) -> Result<bool> {
    match fs::create_dir(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            anyhow::ensure!(
                fs::symlink_metadata(path)?.is_dir(),
                "package path `{}` is not a regular directory",
                path.display()
            );
            Ok(false)
        }
        Err(error) => Err(error).with_context(|| format!("create `{}`", path.display())),
    }
}

/// Fails if the file grew after its size was inspected.
fn read_bounded(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let file = File::open(path)?;
    let length = file.metadata()?.len();
    crate::file_io::read_bounded_bytes(file, length, limit)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("file is larger than {limit} bytes"),
        )
    })
}

fn backup_sibling(path: &Path) -> Result<tempfile::TempDir> {
    let parent = path
        .parent()
        .context("package entry has no parent directory")?;
    tempfile::Builder::new()
        .prefix(".package-backup-")
        .tempdir_in(parent)
        .with_context(|| format!("create backup for `{}`", path.display()))
}

fn metadata_if_present(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("inspect `{}`", path.display())),
    }
}

pub(crate) fn read_optional_regular_file(path: &Path) -> Result<Option<Vec<u8>>> {
    let Some(metadata) = metadata_if_present(path)? else {
        return Ok(None);
    };
    anyhow::ensure!(
        metadata.is_file(),
        "project file `{}` is not a regular file",
        path.display()
    );
    read_bounded(path, metadata.len())
        .with_context(|| format!("read `{}`", path.display()))
        .map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_competing_publisher_cannot_enter_until_rollback_completes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("new");
        let result: Result<()> = transaction(root, |p| {
            p.write(&path, None, b"unpublished")?;
            assert!(transaction(root, |_| Ok(())).is_err());
            anyhow::bail!("stop")
        });
        assert!(result.is_err());
        assert_eq!(fs::read_dir(root).unwrap().count(), 0);
        transaction(root, |p| p.write(&path, None, b"ready")).unwrap();
    }

    #[test]
    fn digests_are_lowercase_sha256() {
        assert_eq!(
            hex_digest(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
