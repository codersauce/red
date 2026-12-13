//! LaunchServices can omit toolchain directories that are present in a terminal.
use std::{
    env,
    ffi::{OsStr, OsString},
    io::{self, Read},
    os::unix::{ffi::OsStrExt, net::UnixStream, process::CommandExt},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub fn restore() {
    let Some(shell) = env::var_os("SHELL") else {
        return;
    };
    let Some(home) = env::var_os("HOME") else {
        return;
    };
    if !Path::new(&shell).is_absolute() {
        return;
    }
    let mut command = Command::new(shell);
    command
        .current_dir(home)
        .args(["-ilc", "printf '\\0revide\\0'; /usr/bin/printenv PATH"]);
    if let Ok(path) = resolve(command, Duration::from_secs(2), env::var_os("PATH")) {
        // Called once in main, before the GUI, logging or runtime starts.
        env::set_var("PATH", path);
    }
}

fn resolve(
    mut command: Command,
    timeout: Duration,
    inherited: Option<OsString>,
) -> io::Result<OsString> {
    // A bounded socket avoids waiting for EOF from inherited descriptors.
    let (output, writer) = UnixStream::pair()?;
    output.set_nonblocking(true)?;
    // SAFETY: only the async-signal-safe setsid runs between fork and exec.
    // Detaching from the terminal keeps interactive shells from using job control.
    unsafe {
        command.pre_exec(|| nix::unistd::setsid().map(|_| ()).map_err(io::Error::other));
    }
    let mut child = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(std::os::fd::OwnedFd::from(writer))
        .spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            break;
        }
        if start.elapsed() >= timeout {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(child.id() as i32),
                nix::sys::signal::Signal::SIGKILL,
            );
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::ErrorKind::TimedOut.into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(command);
    let mut bytes = Vec::new();
    if let Err(error) = output.take(65537).read_to_end(&mut bytes) {
        if error.kind() != io::ErrorKind::WouldBlock {
            return Err(error);
        }
    }
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    if bytes.len() > 65536 {
        return Err(invalid());
    }
    let path = bytes.split(|&b| b == 0).collect::<Vec<_>>();
    let [.., b"revide", value] = path.as_slice() else {
        return Err(invalid());
    };
    let value = value.strip_suffix(b"\n").ok_or_else(invalid)?;
    if value.is_empty() || value.contains(&b'\n') {
        return Err(invalid());
    }
    let mut dirs = inherited
        .iter()
        .flat_map(env::split_paths)
        .collect::<Vec<_>>();
    for dir in env::split_paths(OsStr::from_bytes(value)) {
        if dir.is_absolute() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    env::join_paths(dirs).map_err(|_| invalid())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str) -> Command {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script]);
        cmd
    }

    #[test]
    fn ignores_banner_and_keeps_inherited_precedence() {
        let cmd = shell(r"printf 'hello\000revide\000/tools:/bin:/my tools:.:\n'");
        let path = resolve(cmd, Duration::from_secs(2), Some("/bin".into())).unwrap();
        assert_eq!(path, "/bin:/tools:/my tools");
    }

    #[test]
    fn stalled_or_noisy_shell_does_not_supply_a_path() {
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = shell("(sleep 0.5; touch leaked) & wait");
        cmd.current_dir(dir.path());
        let err = resolve(cmd, Duration::from_millis(150), None).unwrap_err();
        std::thread::sleep(Duration::from_millis(550));
        assert!(!dir.path().join("leaked").exists());
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(resolve(shell("echo /bogus"), Duration::from_secs(2), None).is_err());
    }
}
