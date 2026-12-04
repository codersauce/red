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

/// Publish a complete new file only if the destination is still vacant.
pub(crate) fn write_new_file(path: &std::path::Path, contents: &[u8]) -> io::Result<()> {
    use io::Write as _;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let mut builder = tempfile::Builder::new();
    builder.prefix(".red-save-");
    #[cfg(unix)]
    {
        // Match a normal file creation, including the process umask.
        use std::os::unix::fs::PermissionsExt as _;
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    let mut temporary = builder.tempfile_in(parent)?;
    temporary.write_all(contents)?;
    temporary
        .persist_noclobber(path)
        .map_err(|error| error.error)?;
    Ok(())
}

/// Publish a workspace entry without replacing a concurrently created destination.
pub(crate) fn rename_new(
    source: &std::path::Path,
    destination: &std::path::Path,
) -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    {
        use nix::libc::AT_FDCWD;
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        let from = CString::new(source.as_os_str().as_bytes())?;
        let to = CString::new(destination.as_os_str().as_bytes())?;
        unix::rename_exclusive(AT_FDCWD, &from, AT_FDCWD, &to).map_err(Into::into)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
        let wide = |path: &std::path::Path| -> io::Result<Vec<u16>> {
            let mut s = path.as_os_str().encode_wide().collect::<Vec<_>>();
            if s.contains(&0) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "NUL in file name",
                ));
            }
            s.push(0);
            Ok(s)
        };
        let from = wide(source)?;
        let to = wide(destination)?;
        // SAFETY: both buffers are NUL-terminated and outlive the call.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
    #[cfg(not(any(
        windows,
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple"
    )))]
    {
        // Other targets retain the best-effort preflight.
        match std::fs::symlink_metadata(destination) {
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        std::fs::rename(source, destination)
    }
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

    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    pub(crate) fn rename_exclusive(
        old_parent: std::os::fd::RawFd,
        old_leaf: &std::ffi::CStr,
        new_parent: std::os::fd::RawFd,
        new_leaf: &std::ffi::CStr,
    ) -> Result<(), Errno> {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        // SAFETY: parents are valid descriptors or AT_FDCWD and both paths are valid, NUL-terminated strings.
        let result = unsafe {
            nix::libc::syscall(
                nix::libc::SYS_renameat2,
                old_parent,
                old_leaf.as_ptr(),
                new_parent,
                new_leaf.as_ptr(),
                nix::libc::RENAME_NOREPLACE,
            )
        };
        #[cfg(target_vendor = "apple")]
        // SAFETY: parents are valid descriptors or AT_FDCWD and both paths are valid, NUL-terminated strings.
        let result = unsafe {
            nix::libc::renameatx_np(
                old_parent,
                old_leaf.as_ptr(),
                new_parent,
                new_leaf.as_ptr(),
                nix::libc::RENAME_EXCL,
            )
        };
        if result == 0 {
            return Ok(());
        }
        Err(Errno::last())
    }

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
