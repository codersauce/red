//! Common file primitives. Services choose their path policy, limits and error messages.

use std::{
    io::{self, Read},
    path::Path,
};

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
        .map(|bytes| String::from_utf8(bytes).map_err(|_| invalid_utf8()))
        .transpose()
}

/// Reads a file that a person or another program named. Opening a named pipe waits for a
/// program at its other end, so this refuses it instead. The shell's own pipes, as in
/// `red <(command)`, have that program already.
pub(crate) fn read_file(path: &Path) -> io::Result<Vec<u8>> {
    let refuse = || {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{path:?} is a pipe or socket, not a file"),
        ))
    };
    if is_pipe(path) {
        return refuse();
    }
    #[cfg(unix)]
    if !is_inherited(path) {
        use std::os::unix::fs::{FileTypeExt as _, OpenOptionsExt as _};
        // A pipe can take the file's place at any time, so don't wait here either.
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NONBLOCK)
            .open(path)?;
        if file.metadata()?.file_type().is_fifo() {
            return refuse();
        }
        let mut contents = Vec::new();
        file.read_to_end(&mut contents)?;
        return Ok(contents);
    }
    std::fs::read(path)
}

pub(crate) fn read_text_file(path: &Path) -> io::Result<String> {
    String::from_utf8(read_file(path)?).map_err(|_| invalid_utf8())
}

fn invalid_utf8() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "stream did not contain valid UTF-8",
    )
}

#[cfg(unix)]
fn is_inherited(path: &Path) -> bool {
    ["/dev/fd", "/dev/stdin", "/proc/self/fd"]
        .iter()
        .any(|parent| path.starts_with(parent))
}

/// Whether opening the path could wait for another program.
#[cfg(unix)]
pub(crate) fn is_pipe(path: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt as _;
    !is_inherited(path)
        && std::fs::metadata(path).is_ok_and(|metadata| {
            metadata.file_type().is_fifo() || metadata.file_type().is_socket()
        })
}

#[cfg(not(unix))]
pub(crate) fn is_pipe(_path: &Path) -> bool {
    false
}

/// Writes to a named pipe that another program is reading, without waiting for one.
#[cfg(unix)]
pub(crate) fn write_pipe(path: &Path, contents: &[u8]) -> io::Result<()> {
    use std::{
        io::Write as _,
        os::unix::fs::OpenOptionsExt as _,
        time::{Duration, Instant},
    };
    const PATIENCE: Duration = Duration::from_secs(1);

    let mut pipe = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(nix::libc::O_NONBLOCK)
        .open(path)
        .map_err(|error| match error.raw_os_error() {
            Some(nix::libc::ENXIO) => {
                io::Error::other(format!("no program is reading from the pipe {path:?}"))
            }
            _ => error,
        })?;
    let mut rest = contents;
    let mut last_progress = Instant::now();
    while !rest.is_empty() {
        match pipe.write(rest) {
            Ok(written) => {
                rest = &rest[written..];
                last_progress = Instant::now();
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock
                    && last_progress.elapsed() < PATIENCE =>
            {
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn write_pipe(path: &Path, contents: &[u8]) -> io::Result<()> {
    std::fs::write(path, contents)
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

#[cfg(all(test, unix))]
mod tests {
    use std::{os::unix::fs::OpenOptionsExt as _, time::Duration};

    use nix::sys::stat::Mode;

    use super::*;

    /// Fails instead of hanging the test run if `work` waits for another program.
    fn promptly<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
        let (done, result) = std::sync::mpsc::channel();
        std::thread::spawn(move || done.send(work()));
        result
            .recv_timeout(Duration::from_secs(10))
            .expect("waits for a program at the other end of the pipe")
    }

    fn pipe() -> (tempfile::TempDir, std::path::PathBuf) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("pipe");
        nix::unistd::mkfifo(&path, Mode::S_IRWXU).unwrap();
        (directory, path)
    }

    #[test]
    fn a_named_pipe_is_refused_instead_of_waiting_for_a_writer() {
        let (_directory, path) = pipe();
        assert!(is_pipe(&path));
        let error = promptly(move || read_text_file(&path)).unwrap_err();
        assert!(error.to_string().contains("is a pipe or socket"));
    }

    #[test]
    fn a_named_pipe_is_compared_with_other_files_without_opening_it() {
        let (directory, path) = pipe();
        let other = directory.path().join("other");
        std::fs::write(&other, "").unwrap();
        assert!(!promptly(move || crate::utils::same_file_path(
            &path, &other
        )));
    }

    #[test]
    fn writing_to_a_named_pipe_needs_a_reader() {
        let (_directory, path) = pipe();
        let unread = path.clone();
        let error = promptly(move || write_pipe(&unread, b"text")).unwrap_err();
        assert!(error.to_string().contains("no program is reading"));

        // More than a pipe holds, so the write has to go on while the reader reads.
        let text = "0123456789".repeat(100_000);
        let mut reader = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NONBLOCK)
            .open(&path)
            .unwrap();
        let sent = text.clone();
        let writer = std::thread::spawn(move || write_pipe(&path, sent.as_bytes()));
        let mut received = Vec::new();
        let start = std::time::Instant::now();
        while received.len() < text.len() && start.elapsed() < Duration::from_secs(20) {
            let mut chunk = [0; 4096];
            match reader.read(&mut chunk) {
                Ok(read) => received.extend_from_slice(&chunk[..read]),
                Err(_) => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        writer.join().unwrap().unwrap();
        assert!(received == text.as_bytes());
    }

    #[test]
    fn a_pipe_from_the_shell_is_read_to_its_end() {
        use std::{io::Write as _, os::fd::AsRawFd as _};
        let (reader, writer) = nix::unistd::pipe().unwrap();
        let (reader, mut writer) = (std::fs::File::from(reader), std::fs::File::from(writer));
        writer.write_all(b"from a command").unwrap();
        drop(writer);
        let path = std::path::PathBuf::from(format!("/dev/fd/{}", reader.as_raw_fd()));
        assert_eq!(
            promptly(move || read_text_file(&path)).unwrap(),
            "from a command"
        );
    }
}
