//! Rendezvous paths, liveness checks and Unix endpoint ownership.

use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::time::Duration;
#[cfg(unix)]
use tokio::net::UnixListener;

#[cfg(unix)]
use crate::private_storage::WorkspaceLock;

#[derive(Debug, Clone)]
/// Filesystem rendezvous points for one named detachable session.
pub struct SessionPaths {
    /// Unix-domain socket used for local IPC.
    pub socket: PathBuf,
    /// Private reconnect token used to authenticate clients.
    pub token: PathBuf,
    /// Owner process identifier used to reject stale or spoofed sockets.
    pub pid: PathBuf,
}

impl SessionPaths {
    /// Derives safe session paths beneath `directory`.
    ///
    /// `name` must be a single component containing only ASCII letters,
    /// numbers, dash, underscore, or dot.
    pub fn new(directory: &Path, name: &str) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !name.is_empty()
                && name
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric() || "-_.".contains(character)),
            "detach session names may contain only letters, numbers, dash, underscore, and dot"
        );
        Ok(Self {
            socket: directory.join(format!("{name}.sock")),
            token: directory.join(format!("{name}.token")),
            pid: directory.join(format!("{name}.pid")),
        })
    }
}

#[cfg(unix)]
/// Bound owner endpoint and its private authentication material.
///
/// Dropping this value removes the socket and credentials, then releases the name.
pub struct BoundSession {
    pub(crate) listener: UnixListener,
    pub(crate) paths: SessionPaths,
    token: String,
    // Fields drop after `Drop::drop`, so the name stays claimed during cleanup.
    // The lock file itself remains: removing it could let two owners lock
    // different files of the same name.
    _owner: WorkspaceLock,
}

#[cfg(unix)]
impl BoundSession {
    /// Returns the reconnect token required by clients.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Takes the session out of reach once it begins to end. The name stays claimed until
    /// this value drops.
    pub(crate) fn withdraw(&self) {
        _ = std::fs::remove_file(&self.paths.socket);
        _ = std::fs::remove_file(&self.paths.token);
        _ = std::fs::remove_file(&self.paths.pid);
    }
}

#[cfg(unix)]
impl Drop for BoundSession {
    fn drop(&mut self) {
        self.withdraw();
    }
}

#[cfg(unix)]
/// Creates the authenticated IPC endpoint for a named session.
///
/// The directory, socket, token, and PID file receive owner-only
/// permissions. Existing rendezvous files are removed only after verifying
/// that they do not identify a live owner.
pub fn bind_session(directory: &Path, name: &str) -> anyhow::Result<BoundSession> {
    use std::os::unix::fs::PermissionsExt as _;

    std::fs::create_dir_all(directory)?;
    anyhow::ensure!(
        !std::fs::symlink_metadata(directory)?
            .file_type()
            .is_symlink(),
        "detach session directory must not be a symlink"
    );
    std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
    let paths = SessionPaths::new(directory, name)?;
    // The PID and token appear after the socket, so liveness alone cannot
    // protect an owner that is still starting.
    let owner = WorkspaceLock::try_acquire(&owner_lock_path(directory, name))?
        .ok_or_else(|| anyhow::anyhow!("detach session `{name}` is already running"))?;
    if std::fs::symlink_metadata(&paths.socket).is_ok() {
        let active = session_is_active(directory, name)?;
        anyhow::ensure!(!active, "detach session `{name}` is already running");
        _ = std::fs::remove_file(&paths.socket);
    }
    if std::fs::symlink_metadata(&paths.token).is_ok() {
        std::fs::remove_file(&paths.token)?;
    }
    if std::fs::symlink_metadata(&paths.pid).is_ok() {
        std::fs::remove_file(&paths.pid)?;
    }
    let listener = UnixListener::bind(&paths.socket)?;
    std::fs::set_permissions(&paths.socket, std::fs::Permissions::from_mode(0o600))?;
    let token = uuid::Uuid::new_v4().to_string();
    write_private_file(&paths.token, token.as_bytes())?;
    write_private_file(&paths.pid, std::process::id().to_string().as_bytes())?;
    Ok(BoundSession {
        listener,
        paths,
        token,
        _owner: owner,
    })
}

#[cfg(unix)]
fn owner_lock_path(directory: &Path, name: &str) -> PathBuf {
    directory.join(format!("{name}.lock"))
}

#[cfg(unix)]
/// Waits until no owner holds this name any more. Returns `false` if one still does after
/// `limit`.
///
/// An owner that has been asked to stop still saves its work and ends its programs.
pub async fn wait_for_session_end(
    directory: &Path,
    name: &str,
    limit: Duration,
) -> anyhow::Result<bool> {
    SessionPaths::new(directory, name)?;
    let deadline = tokio::time::Instant::now() + limit;
    while owner_is_present(directory, name)? {
        if tokio::time::Instant::now() >= deadline {
            return Ok(false);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Ok(true)
}

#[cfg(unix)]
/// Waits until a new owner can use this name. An owner that is just ending gets time until
/// `limit`; one that runs is an error at once.
pub async fn wait_for_free_session(
    directory: &Path,
    name: &str,
    limit: Duration,
) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        anyhow::ensure!(
            !session_is_active(directory, name)?,
            "detach session `{name}` is already running; use `red --attach {name}`"
        );
        if !owner_is_present(directory, name)? {
            return Ok(());
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "detach session `{name}` is still ending; try again in a moment"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[cfg(unix)]
fn owner_is_present(directory: &Path, name: &str) -> anyhow::Result<bool> {
    let lock = owner_lock_path(directory, name);
    // Looking must not create the file.
    if std::fs::symlink_metadata(&lock).is_err() {
        return Ok(false);
    }
    Ok(WorkspaceLock::try_acquire(&lock)?.is_none())
}

#[cfg(unix)]
/// Checks whether a named session has a live, matching socket owner.
///
/// A PID file alone is insufficient: the socket must connect and its peer PID
/// must match the recorded owner.
pub fn session_is_active(directory: &Path, name: &str) -> anyhow::Result<bool> {
    use std::os::unix::fs::FileTypeExt as _;

    let paths = SessionPaths::new(directory, name)?;
    let socket_is_valid = std::fs::symlink_metadata(&paths.socket)
        .is_ok_and(|metadata| metadata.file_type().is_socket());
    let token_is_valid = std::fs::symlink_metadata(&paths.token)
        .is_ok_and(|metadata| metadata.file_type().is_file());
    let owner_pid = std::fs::read_to_string(&paths.pid)
        .ok()
        .and_then(|pid| pid.trim().parse::<i32>().ok())
        .filter(|pid| process_is_alive(*pid));
    let Some(owner_pid) = owner_pid.filter(|_| socket_is_valid && token_is_valid) else {
        return Ok(false);
    };
    let Ok(socket) = std::os::unix::net::UnixStream::connect(&paths.socket) else {
        return Ok(false);
    };
    Ok(socket_peer_pid(&socket).is_ok_and(|peer_pid| peer_pid == owner_pid))
}

#[cfg(unix)]
/// Checks whether the configured rendezvous directory contains any live owner.
pub fn any_session_active(directory: &Path) -> anyhow::Result<bool> {
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        let file_name = entry.file_name();
        let Some(name) = file_name
            .to_str()
            .and_then(|name| name.strip_suffix(".pid"))
        else {
            continue;
        };
        if SessionPaths::new(directory, name).is_ok() && session_is_active(directory, name)? {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(unix)]
fn write_private_file(path: &Path, contents: &[u8]) -> anyhow::Result<()> {
    use std::{io::Write as _, os::unix::fs::OpenOptionsExt as _};

    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(contents)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(unix)]
fn process_is_alive(pid: i32) -> bool {
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), /*signal*/ None).is_ok()
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn socket_peer_pid(socket: &std::os::unix::net::UnixStream) -> std::io::Result<i32> {
    use std::{mem, os::fd::AsRawFd as _};

    let mut credentials = nix::libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut length = mem::size_of::<nix::libc::ucred>() as nix::libc::socklen_t;
    // SAFETY: the socket is connected and the output pointer and length describe a valid ucred.
    let result = unsafe {
        nix::libc::getsockopt(
            socket.as_raw_fd(),
            nix::libc::SOL_SOCKET,
            nix::libc::SO_PEERCRED,
            std::ptr::addr_of_mut!(credentials).cast(),
            std::ptr::addr_of_mut!(length),
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    if length as usize != mem::size_of::<nix::libc::ucred>() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "detach socket returned an invalid peer credential",
        ));
    }
    Ok(credentials.pid)
}

#[cfg(target_os = "macos")]
fn socket_peer_pid(socket: &std::os::unix::net::UnixStream) -> std::io::Result<i32> {
    use std::{mem, os::fd::AsRawFd as _};

    let mut pid: nix::libc::pid_t = 0;
    let mut length = mem::size_of::<nix::libc::pid_t>() as nix::libc::socklen_t;
    // SAFETY: the socket is connected and the output pointer and length describe a valid pid_t.
    let result = unsafe {
        nix::libc::getsockopt(
            socket.as_raw_fd(),
            nix::libc::SOL_LOCAL,
            nix::libc::LOCAL_PEEREPID,
            std::ptr::addr_of_mut!(pid).cast(),
            std::ptr::addr_of_mut!(length),
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    if length as usize != mem::size_of::<nix::libc::pid_t>() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "detach socket returned an invalid peer credential",
        ));
    }
    Ok(pid)
}

#[cfg(all(
    unix,
    not(any(target_os = "linux", target_os = "android", target_os = "macos"))
))]
fn socket_peer_pid(_socket: &std::os::unix::net::UnixStream) -> std::io::Result<i32> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "detach socket peer identity is unavailable on this platform",
    ))
}
