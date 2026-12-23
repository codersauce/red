use std::{
    fs, io,
    os::unix::{
        io::{IntoRawFd, RawFd},
        prelude::AsRawFd,
    },
};

use libc::size_t;

/// A file descriptor wrapper.
///
/// It allows to retrieve raw file descriptor, write to the file descriptor and
/// mainly it closes the file descriptor once dropped.
#[derive(Debug)]
pub struct FileDesc {
    fd: RawFd,
    close_on_drop: bool,
}

impl FileDesc {
    /// Constructs a new `FileDesc` with the given `RawFd`.
    ///
    /// # Arguments
    ///
    /// * `fd` - raw file descriptor
    /// * `close_on_drop` - specify if the raw file descriptor should be closed once the `FileDesc` is dropped
    pub fn new(fd: RawFd, close_on_drop: bool) -> FileDesc {
        FileDesc { fd, close_on_drop }
    }

    pub fn read(&self, buffer: &mut [u8], size: usize) -> io::Result<usize> {
        let result = unsafe {
            libc::read(
                self.fd,
                buffer.as_mut_ptr() as *mut libc::c_void,
                size as size_t,
            )
        };

        if result < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(result as usize)
        }
    }

    /// Returns the underlying file descriptor.
    pub fn raw_fd(&self) -> RawFd {
        self.fd
    }
}

impl Drop for FileDesc {
    fn drop(&mut self) {
        if self.close_on_drop {
            // Note that errors are ignored when closing a file descriptor. The
            // reason for this is that if an error occurs we don't actually know if
            // the file descriptor was closed or not, and if we retried (for
            // something like EINTR), we might close another valid file descriptor
            // opened after we closed ours.
            let _ = unsafe { libc::close(self.fd) };
        }
    }
}

impl AsRawFd for FileDesc {
    fn as_raw_fd(&self) -> RawFd {
        self.raw_fd()
    }
}

/// Creates a file descriptor pointing to the standard input or the terminal.
pub fn tty_fd() -> io::Result<FileDesc> {
    if unsafe { libc::isatty(libc::STDIN_FILENO) == 1 } {
        return Ok(FileDesc::new(libc::STDIN_FILENO, false));
    }
    // kqueue refuses to watch `/dev/tty`, but accepts the device behind it.
    #[cfg(target_os = "macos")]
    for fd in [libc::STDOUT_FILENO, libc::STDERR_FILENO] {
        if let Some(Ok(tty)) = terminal_device(fd).map(open_terminal) {
            return Ok(tty);
        }
    }
    open_terminal("/dev/tty")
}

fn open_terminal(path: impl AsRef<std::path::Path>) -> io::Result<FileDesc> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY)
        .open(path)?;
    Ok(FileDesc::new(file.into_raw_fd(), true))
}

/// The device of the terminal that a file descriptor is connected to.
#[cfg(target_os = "macos")]
fn terminal_device(fd: RawFd) -> Option<std::path::PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut name = [0; libc::PATH_MAX as usize];
    if unsafe { libc::ttyname_r(fd, name.as_mut_ptr(), name.len()) } != 0 {
        return None;
    }
    let name = unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) };
    Some(std::ffi::OsStr::from_bytes(name.to_bytes()).into())
}

#[cfg(all(
    test,
    target_os = "macos",
    feature = "events",
    not(feature = "use-dev-tty")
))]
mod tests {
    use super::*;
    use crate::event::source::{unix::UnixInternalEventSource, EventSource};

    #[test]
    fn red_reads_keys_from_the_device_of_another_terminal() {
        let (mut ours, mut theirs) = (0, 0);
        let null = std::ptr::null_mut::<libc::c_void>();
        assert_eq!(
            unsafe {
                libc::openpty(
                    &mut ours,
                    &mut theirs,
                    null.cast(),
                    null.cast(),
                    null.cast(),
                )
            },
            0
        );
        let (ours, theirs) = (FileDesc::new(ours, true), FileDesc::new(theirs, true));
        unsafe {
            let mut mode = std::mem::zeroed();
            assert_eq!(libc::tcgetattr(theirs.raw_fd(), &mut mode), 0);
            libc::cfmakeraw(&mut mode);
            assert_eq!(libc::tcsetattr(theirs.raw_fd(), libc::TCSANOW, &mode), 0);
        }

        let device = terminal_device(theirs.raw_fd()).unwrap();
        assert_ne!(device, std::path::Path::new("/dev/tty"));
        let input = open_terminal(device).unwrap();
        let mut source = UnixInternalEventSource::from_file_descriptor(input).unwrap();
        assert_eq!(
            unsafe { libc::write(ours.raw_fd(), b"a".as_ptr().cast(), 1) },
            1
        );
        let event = source
            .try_read(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        assert!(format!("{event:?}").contains("Char('a')"), "{event:?}");
    }
}
