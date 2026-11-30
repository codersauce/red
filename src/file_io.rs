//! Common file primitives. Services choose their path policy, limits and error messages.

use std::io::{self, Read};

/// Returns None if either the initial size or the bytes actually read exceed
/// the limit. The second check covers growth after the metadata lookup.
pub(crate) fn read_bounded_bytes(
    reader: impl Read,
    length: u64,
    limit: u64,
) -> io::Result<Option<Vec<u8>>> {
    let Ok(capacity) = usize::try_from(length) else {
        return Ok(None);
    };
    if length > limit {
        return Ok(None);
    }
    let mut bytes = Vec::with_capacity(capacity);
    reader
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= limit).then_some(bytes))
}

pub(crate) fn read_bounded_text(
    reader: impl Read,
    length: u64,
    limit: u64,
) -> io::Result<Option<String>> {
    read_bounded_bytes(reader, length, limit)?
        .map(|bytes| {
            String::from_utf8(bytes).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "stream did not contain valid UTF-8",
                )
            })
        })
        .transpose()
}

#[cfg(unix)]
pub(crate) mod unix {
    use nix::{
        errno::Errno,
        fcntl::{openat, OFlag},
        sys::stat::{mkdirat, Mode},
    };
    use std::{
        ffi::OsStr,
        fs::{File, Metadata},
        os::fd::{AsRawFd, FromRawFd},
    };

    pub(crate) enum Open {
        Read,
        Directory,
        CreateNew(u32),
        Claim,
    }

    /// Opens one component under a pinned parent without following the leaf.
    /// Only the filesystem root may be opened without a parent.
    pub(crate) fn open_at(parent: Option<&File>, name: &OsStr, how: Open) -> Result<File, Errno> {
        if parent.is_none() {
            if name != "/" || !matches!(how, Open::Directory) {
                return Err(Errno::EINVAL);
            }
        } else if std::path::Path::new(name).file_name() != Some(name) {
            return Err(Errno::EINVAL);
        }
        let (flags, mode) = match how {
            Open::Read => (OFlag::O_RDONLY | OFlag::O_NONBLOCK, 0),
            Open::Directory => (OFlag::O_RDONLY | OFlag::O_NONBLOCK | OFlag::O_DIRECTORY, 0),
            Open::CreateNew(mode) => (OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL, mode),
            Open::Claim => (OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_NONBLOCK, 0o600),
        };
        let raw = openat(
            parent.map(AsRawFd::as_raw_fd),
            name,
            flags | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            Mode::from_bits_truncate(mode as _),
        )?;
        // SAFETY: openat returned a new owned descriptor and this File takes sole ownership.
        Ok(unsafe { File::from_raw_fd(raw) })
    }

    /// Validates an existing child, or creates it and opens the resulting
    /// directory again. The flag reports whether this caller created it.
    pub(crate) fn open_or_create_child<E: From<Errno>>(
        parent: &File,
        name: &OsStr,
        mode: u32,
        before_create: impl FnOnce() -> Result<(), E>,
    ) -> Result<(File, bool), E> {
        let open = || open_at(Some(parent), name, Open::Directory);
        match open() {
            Ok(dir) => return Ok((dir, false)),
            Err(Errno::ENOENT) => {}
            Err(e) => return Err(e.into()),
        }
        before_create()?;
        let created = match mkdirat(
            Some(parent.as_raw_fd()),
            name,
            Mode::from_bits_truncate(mode as _),
        ) {
            Ok(()) => true,
            Err(Errno::EEXIST) => false,
            Err(e) => return Err(e.into()),
        };
        Ok((open()?, created))
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) struct FileFingerprint {
        device: u64,
        inode: u64,
        mode: u32,
        pub(crate) len: u64,
        modified_seconds: i64,
        modified_nanoseconds: i64,
        changed_seconds: i64,
        changed_nanoseconds: i64,
    }

    impl FileFingerprint {
        pub(crate) fn from_metadata(metadata: &Metadata) -> Self {
            use std::os::unix::fs::MetadataExt;

            Self {
                device: metadata.dev(),
                inode: metadata.ino(),
                mode: metadata.mode(),
                len: metadata.len(),
                modified_seconds: metadata.mtime(),
                modified_nanoseconds: metadata.mtime_nsec(),
                changed_seconds: metadata.ctime(),
                changed_nanoseconds: metadata.ctime_nsec(),
            }
        }
    }
}
