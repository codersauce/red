//! Publication of generated package files. A directory claim serializes Husk
//! writers while a journal reverses completed operations on failure.

use anyhow::{Context, Result};
use husk_extension::ComponentDigest;
use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

pub const MAX_ADAPTER_REPORT_BYTES: u64 = 16 * 1024 * 1024;

pub fn read_adapter_report(path: &Path) -> Result<Vec<u8>> {
    let metadata =
        fs::symlink_metadata(path).with_context(|| format!("inspect `{}`", path.display()))?;
    anyhow::ensure!(
        metadata.is_file(),
        "adapter selection report is not a regular file"
    );
    match husk_extension::read_bounded_file(path, MAX_ADAPTER_REPORT_BYTES) {
        Err(husk_extension::FileReadError::TooLarge { .. }) => {
            anyhow::bail!("adapter selection report exceeds the 16 MiB install limit")
        }
        result => result.with_context(|| format!("read `{}`", path.display())),
    }
}

pub fn hex_digest(bytes: &[u8]) -> String {
    ComponentDigest::of(bytes).to_string()
}

pub(super) struct Claim {
    _file: File,
}

impl Claim {
    pub(super) fn acquire(root: &Path) -> Result<Self> {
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
        written: ComponentDigest,
    },
    Directory(PathBuf),
    Bundle(PathBuf),
}

impl Undo {
    fn apply(self) -> Result<()> {
        match self {
            Self::Directory(path) => {
                fs::remove_dir(&path).with_context(|| format!("remove `{}`", path.display()))
            }
            Self::Bundle(path) => fs::remove_dir_all(&path)
                .with_context(|| format!("remove bundle `{}`", path.display())),
            Self::File {
                path,
                original,
                written,
            } => {
                let current = read_optional_regular_file(&path)?;
                let Some(current) = current else {
                    if original.is_none() {
                        return Ok(());
                    }
                    anyhow::bail!("`{}` was removed after publication", path.display());
                };
                anyhow::ensure!(
                    ComponentDigest::of(&current) == written,
                    "`{}` changed after publication",
                    path.display()
                );
                if let Some(original) = original {
                    publish_file(&path, &original, true)
                } else {
                    fs::remove_file(&path).with_context(|| format!("remove `{}`", path.display()))
                }
            }
        }
    }
}

pub struct Publication {
    changes: Vec<Undo>,
}

/// Serialize cooperating writers and revert successful changes on an error.
/// The closure is responsible for selecting paths belonging to its package.
pub fn transaction<T>(root: &Path, apply: impl FnOnce(&mut Publication) -> Result<T>) -> Result<T> {
    let _claim = Claim::acquire(root)?;
    run(apply)
}

/// Publish into a new or existing project root and remove an empty root
/// created by this transaction if initialization fails.
pub fn initialize<T>(root: &Path, apply: impl FnOnce(&mut Publication) -> Result<T>) -> Result<T> {
    let created = ensure_directory(root)?;
    let _claim = Claim::acquire(root)?;
    let result = run(apply);
    // A competing Windows claim creates a file, preventing remove_dir.
    #[cfg(windows)]
    drop(_claim);
    if result.is_err() && created {
        let _ = fs::remove_dir(root);
    }
    result
}

fn run<T>(apply: impl FnOnce(&mut Publication) -> Result<T>) -> Result<T> {
    let mut publication = Publication {
        changes: Vec::new(),
    };
    match apply(&mut publication) {
        Ok(result) => Ok(result),
        Err(error) => {
            for change in publication.changes.into_iter().rev() {
                if let Err(rollback) = change.apply() {
                    // Earlier bundles may still be referenced by a manifest
                    // whose restoration failed. Keep their files available.
                    anyhow::bail!("{error:#}; package rollback failed: {rollback:#}");
                }
            }
            Err(error)
        }
    }
}

impl Publication {
    pub fn directory(&mut self, path: &Path) -> Result<()> {
        if ensure_directory(path)? {
            self.changes.push(Undo::Directory(path.to_owned()));
        }
        Ok(())
    }

    pub fn publish_bundle(&mut self, staged: &Path, destination: &Path) -> Result<()> {
        fs::rename(staged, destination)
            .with_context(|| format!("publish adapter bundle `{}`", destination.display()))?;
        self.changes.push(Undo::Bundle(destination.to_owned()));
        Ok(())
    }

    pub fn write(&mut self, path: &Path, original: Option<Vec<u8>>, contents: &[u8]) -> Result<()> {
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
            written: ComponentDigest::of(contents),
        });
        Ok(())
    }
}

pub(super) fn publish_file(path: &Path, contents: &[u8], replace: bool) -> Result<()> {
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

pub fn write_new_file(path: &Path, contents: &[u8]) -> Result<()> {
    anyhow::ensure!(!path.exists(), "output `{}` already exists", path.display());
    publish_file(path, contents, false)
}

pub fn ensure_directory(path: &Path) -> Result<bool> {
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

pub fn read_optional_regular_file(path: &Path) -> Result<Option<Vec<u8>>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("inspect `{}`", path.display())),
    };
    anyhow::ensure!(
        metadata.is_file(),
        "project file `{}` is not a regular file",
        path.display()
    );
    husk_extension::read_bounded_file(path, metadata.len())
        .with_context(|| format!("read `{}`", path.display()))
        .map(Some)
}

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
