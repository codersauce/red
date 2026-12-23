//! File primitives for private workspace records and exclusive claims.
//!
//! Stores choose their path, schema, limit and recovery policy. A successful
//! replacement publishes a complete synced file. Claims last until the owning
//! guard drops, including when a child temporarily inherits its descriptor.

use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Write as _},
    path::Path,
};

#[derive(Debug)]
pub(crate) struct WorkspaceLock(File);

impl Drop for WorkspaceLock {
    fn drop(&mut self) {
        // A child process can still have the descriptor open between fork and exec.
        // Release the lock without waiting for every copy of the descriptor to close.
        if let Err(error) = self.0.unlock() {
            crate::log!("Could not release workspace lock: {error}");
        }
    }
}

impl WorkspaceLock {
    pub(crate) fn try_acquire(path: &Path) -> io::Result<Option<Self>> {
        Self::try_claim(Self::open(path)?)
    }

    pub(crate) fn open(path: &Path) -> io::Result<File> {
        private_file_options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
    }

    /// Serialize a short synchronous read/modify/write of a shared record.
    pub(crate) fn acquire(path: &Path) -> io::Result<Self> {
        let lock = Self::open(path)?;
        Self::validate(&lock)?;
        lock.lock()?;
        Ok(Self(lock))
    }

    fn validate(lock: &File) -> io::Result<()> {
        let metadata = lock.metadata()?;
        ensure_regular(&metadata, "workspace lock")?;
        #[cfg(windows)]
        if is_reparse_point(&metadata) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "workspace lock must not be a reparse point",
            ));
        }

        Ok(())
    }

    pub(crate) fn try_claim(lock: File) -> io::Result<Option<Self>> {
        Self::validate(&lock)?;
        Self::try_lock_file(lock)
    }

    /// Lock a file already opened and validated under the caller's path policy.
    pub(crate) fn try_lock_file(lock: File) -> io::Result<Option<Self>> {
        match lock.try_lock() {
            Ok(()) => Ok(Some(Self(lock))),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }

    pub(crate) fn file(&self) -> &File {
        &self.0
    }

    #[cfg(all(test, unix))]
    pub(crate) fn duplicate_descriptor(&self) -> File {
        self.0.try_clone().unwrap()
    }
}

fn private_file_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options
            .mode(0o600)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options
}

fn ensure_regular(metadata: &fs::Metadata, name: &str) -> io::Result<()> {
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{name} must be a regular file"),
        ));
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

pub(crate) fn ensure_private_directory(directory: &Path, name: &str) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    let metadata = fs::symlink_metadata(directory)?;
    if !metadata.is_dir() {
        return Err(io::Error::other(format!(
            "{name} directory must be a real directory"
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if metadata.permissions().mode() & 0o7777 != 0o700 {
            fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

pub(crate) fn read_json<T: serde::de::DeserializeOwned>(
    path: &Path,
    name: &str,
    limit: u64,
) -> anyhow::Result<Option<T>> {
    let file = match open_regular(path, name) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    anyhow::ensure!(
        metadata.len() <= limit,
        "{name} must be a bounded regular file"
    );
    let contents = crate::file_io::read_bounded_bytes(file, metadata.len(), limit)?
        .ok_or_else(|| anyhow::anyhow!("{name} exceeds its read limit"))?;
    Ok(Some(serde_json::from_slice(&contents)?))
}

pub(crate) fn open_regular(path: &Path, name: &str) -> io::Result<File> {
    #[cfg(unix)]
    let file = private_file_options().read(true).open(path)?;
    #[cfg(not(unix))]
    let file = {
        // Synced directories on Windows can expose reparse metadata for
        // ordinary files. Validate the entry, then open its contents normally.
        ensure_regular(&fs::symlink_metadata(path)?, name)?;
        File::open(path)?
    };
    ensure_regular(&file.metadata()?, name)?;
    Ok(file)
}

pub(crate) fn write_record(destination: &Path, name: &str, contents: &[u8]) -> anyhow::Result<()> {
    let directory = destination
        .parent()
        .ok_or_else(|| anyhow::anyhow!("{name} requires a directory"))?;
    ensure_private_directory(directory, name)?;
    match fs::symlink_metadata(destination) {
        Ok(metadata) => ensure_regular(&metadata, name)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(replace_contents(destination, contents)?)
}

/// Publish synced owner-only bytes in an existing caller-managed directory.
pub(crate) fn replace_contents(destination: &Path, contents: &[u8]) -> io::Result<()> {
    let directory = destination
        .parent()
        .ok_or_else(|| io::Error::other("missing record directory"))?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;

        temporary
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    temporary.write_all(contents)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(destination)
        .map_err(|error| error.error)?;
    Ok(())
}
