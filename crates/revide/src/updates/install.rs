//! Only replace a recognized desktop distribution. Never write into a CLI prefix.
use anyhow::{ensure, Context, Result};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
use tempfile::TempDir;

pub struct Session {
    lock: File,
    executable: PathBuf,
    identity: same_file::Handle,
    pub stamp: PathBuf,
}

impl Session {
    pub fn start() -> Result<Self> {
        let dir = eframe::storage_dir("Revide").context("No application data directory")?;
        fs::create_dir_all(&dir)?;
        let executable = std::env::current_exe()?.canonicalize()?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("update.lock"))?;
        lock.try_lock_shared()?;
        Ok(Self {
            lock,
            identity: same_file::Handle::from_path(&executable)?,
            executable,
            stamp: dir.join(format!("checked-{}", env!("CARGO_PKG_VERSION"))),
        })
    }

    pub fn root(&self) -> Option<PathBuf> {
        managed_root(&self.executable)
    }

    /// Preflight before asking the editor to quit. Recheck during installation
    /// because a second process can start while the user is saving.
    pub fn can_restart(&self) -> Result<()> {
        self.lock.unlock()?;
        let exclusive = self.lock_exclusively();
        if exclusive.is_ok() {
            self.lock.unlock()?;
        }
        self.lock.lock_shared()?;
        exclusive.context("Close other Revide windows before restarting")?;
        ensure!(
            self.identity == same_file::Handle::from_path(&self.executable)?,
            "Revide changed on disk"
        );
        Ok(())
    }

    /// A process that another window starts holds a copy of its lock for an instant. If the
    /// window closes just then, the lock outlives it, so a single attempt isn't enough.
    fn lock_exclusively(&self) -> std::result::Result<(), fs::TryLockError> {
        let deadline = Instant::now() + Duration::from_millis(250);
        loop {
            match self.lock.try_lock() {
                Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                result => return result,
            }
        }
    }

    pub fn apply(self, staged: Staged, restart: bool) -> Result<()> {
        self.lock.unlock()?;
        self.lock_exclusively()
            .context("Another Revide window is open")?;
        ensure!(
            self.identity == same_file::Handle::from_path(&self.executable)?,
            "Revide changed on disk"
        );
        ensure!(
            self.root().as_ref() == Some(&staged.root),
            "Installation changed"
        );
        staged.install(restart)
    }
}

fn managed_root(exe: &Path) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let app = exe.ancestors().nth(3)?;
        if exe.ends_with("Revide.app/Contents/MacOS/revide")
            && app.join("Contents/_CodeSignature/CodeResources").is_file()
            && !app
                .components()
                .any(|p| p.as_os_str() == "AppTranslocation")
        {
            return Some(app.to_owned());
        }
    }
    #[cfg(target_os = "linux")]
    {
        let root = PathBuf::from(std::env::var_os("HOME")?).join(".local/opt/revide");
        if exe == root.join("usr/bin/revide")
            && fs::read_to_string(root.join(".revide-install"))
                .ok()?
                .trim()
                == "codersauce/red:1"
        {
            return Some(root);
        }
    }
    #[cfg(windows)]
    {
        let root = PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("Programs/Revide")
            .canonicalize()
            .ok()?;
        if exe == root.join("revide.exe") && root.join("unins000.exe").is_file() {
            return Some(root);
        }
    }
    None
}

pub struct Staged {
    dir: TempDir,
    root: PathBuf,
}

impl Staged {
    pub fn prepare(root: PathBuf, archive: tempfile::NamedTempFile, version: &str) -> Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix(".revide-")
            .tempdir_in(root.parent().context("No install parent")?)?;
        #[cfg(target_os = "macos")]
        {
            ensure!(
                Command::new("/usr/bin/ditto")
                    .args(["-x", "-k"])
                    .arg(archive.path())
                    .arg(dir.path())
                    .status()?
                    .success(),
                "Cannot unpack Revide"
            );
            let app = dir.path().join("Revide.app");
            ensure!(Command::new("/usr/bin/codesign").args(["--verify","--deep","--strict",
                "-R=anchor apple generic and identifier \"dev.getred.revide\" and certificate leaf[subject.OU] = \"UXWHD5F6F4\""])
                .arg(&app).status()?.success(), "Revide signature rejected");
            ensure!(
                Command::new("/usr/sbin/spctl")
                    .args(["--assess", "--type", "execute"])
                    .arg(&app)
                    .status()?
                    .success(),
                "Gatekeeper rejected Revide"
            );
            verify_version(&app.join("Contents/MacOS/revide"), version)?;
        }
        #[cfg(target_os = "linux")]
        {
            let app = dir.path().join("revide");
            fs::create_dir(&app)?;
            let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive));
            for entry in tar.entries()? {
                let mut entry = entry?;
                let kind = entry.header().entry_type();
                if kind.is_file() && entry.path()?.as_ref() == Path::new("install-linux.sh") {
                    continue;
                }
                ensure!(
                    (kind.is_file() || kind.is_dir()) && entry.path()?.starts_with("usr"),
                    "Unexpected archive entry"
                );
                ensure!(entry.unpack_in(&app)?, "Invalid archive path");
            }
            fs::write(app.join(".revide-install"), "codersauce/red:1\n")?;
            verify_version(&app.join("usr/bin/revide"), version)?;
        }
        #[cfg(windows)]
        {
            let _ = version;
            fs::copy(archive.path(), dir.path().join("setup.exe"))?;
        }
        Ok(Self { dir, root })
    }

    #[cfg(unix)]
    fn install(self, restart: bool) -> Result<()> {
        let (app, binary) = if cfg!(target_os = "macos") {
            ("Revide.app", "Contents/MacOS/revide")
        } else {
            ("revide", "usr/bin/revide")
        };
        let new = self.dir.path().join(app);
        exchange(&new, &self.root)?;
        if restart {
            if let Err(err) = Command::new(self.root.join(binary))
                .arg("--desktop")
                .spawn()
            {
                if let Err(rollback) = exchange(&new, &self.root) {
                    let backup = self.dir.keep();
                    anyhow::bail!(
                        "Relaunch failed ({err}), rollback failed ({rollback}), backup at {}",
                        backup.display()
                    );
                }
                return Err(err.into());
            }
        }
        Ok(())
    }

    #[cfg(windows)]
    fn install(self, restart: bool) -> Result<()> {
        let mut setup = Command::new(self.dir.path().join("setup.exe"));
        setup
            .args([
                "/VERYSILENT",
                "/SUPPRESSMSGBOXES",
                "/NORESTART",
                "/NOCLOSEAPPLICATIONS",
            ])
            .arg(format!("/DIR={}", self.root.display()))
            .arg(format!("/REVIDEPID={}", std::process::id()));
        if restart {
            setup.arg("/REVIDERESTART=1");
        }
        setup.spawn()?;
        let _ = self.dir.keep();
        Ok(())
    }
}

#[cfg(unix)]
fn verify_version(exe: &Path, version: &str) -> Result<()> {
    // Use the OS launcher so checking an update never prompts the user
    // to install Xcode command line tools.
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut arch = Command::new("/usr/bin/arch");
        arch.arg(if cfg!(target_arch = "aarch64") {
            "-arm64"
        } else {
            "-x86_64"
        })
        .arg(exe);
        arch
    };
    #[cfg(not(target_os = "macos"))]
    let mut command = Command::new(exe);
    command.arg("--version");
    let mut waits = red::utils::BUSY_PROGRAM_WAITS.into_iter();
    let output = loop {
        match command.output() {
            Err(err) if err.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                match waits.next() {
                    Some(wait) => std::thread::sleep(wait),
                    None => return Err(err.into()),
                }
            }
            result => break result?,
        }
    };
    ensure!(
        output.status.success()
            && String::from_utf8(output.stdout)?.trim() == format!("revide {version}"),
        "Unexpected Revide version"
    );
    Ok(())
}

#[cfg(unix)]
fn exchange(a: &Path, b: &Path) -> std::io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let a = CString::new(a.as_os_str().as_bytes())?;
    let b = CString::new(b.as_os_str().as_bytes())?;
    // SAFETY: both NUL-terminated paths live for the duration of this call.
    let result = unsafe {
        #[cfg(target_os = "macos")]
        {
            libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP)
        }
        #[cfg(target_os = "linux")]
        {
            libc::renameat2(
                libc::AT_FDCWD,
                a.as_ptr(),
                libc::AT_FDCWD,
                b.as_ptr(),
                libc::RENAME_EXCHANGE,
            )
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            -1
        }
    };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn restart_waits_for_other_windows() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("session");
        let first = File::create(&path)?;
        let other = File::open(&path)?;
        first.lock_shared()?;
        other.lock_shared()?;
        let session = Session {
            lock: first,
            executable: path.clone(),
            identity: same_file::Handle::from_path(&path)?,
            stamp: path,
        };
        assert!(session.can_restart().is_err());
        drop(other);
        session.can_restart()?;

        // As a process does that the other window started just before it closed.
        let other = File::open(&session.stamp)?;
        other.lock_shared()?;
        let copy = other.try_clone()?;
        drop(other);
        let child = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            drop(copy);
        });
        let result = session.can_restart();
        child.join().unwrap();
        result
    }

    #[test]
    fn failed_restart_restores_the_entire_previous_install() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("original");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("old"), "saved").unwrap();
        let dir = tempfile::tempdir_in(parent.path()).unwrap();
        let name = if cfg!(target_os = "macos") {
            "Revide.app"
        } else {
            "revide"
        };
        fs::create_dir(dir.path().join(name)).unwrap();
        let staged = Staged {
            dir,
            root: root.clone(),
        };
        assert!(staged.install(true).is_err());
        assert_eq!(fs::read(root.join("old")).unwrap(), b"saved");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn an_unpacked_program_that_is_still_busy_is_checked_a_moment_later() {
        use std::{io::Write as _, os::unix::fs::OpenOptionsExt as _};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("revide");
        let mut options = File::options();
        let mut file = options
            .write(true)
            .create(true)
            .mode(0o755)
            .open(&path)
            .unwrap();
        file.write_all(b"#!/bin/sh\necho revide 1.2.3\n").unwrap();
        let closed = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            drop(file);
        });
        verify_version(&path, "1.2.3").unwrap();
        closed.join().unwrap();
    }

    #[test]
    #[ignore = "requires a verified official archive for this host"]
    fn packaged_upgrade() -> Result<()> {
        let parent = tempfile::tempdir()?;
        let root = parent.path().join("previous");
        fs::create_dir(&root)?;
        #[cfg(target_os = "linux")]
        if let Some(previous) = std::env::var_os("REVIDE_PREVIOUS") {
            tar::Archive::new(flate2::read::GzDecoder::new(File::open(previous)?)).unpack(&root)?;
            verify_version(&root.join("usr/bin/revide"), "0.1.0")?;
        }
        let mut archive = tempfile::NamedTempFile::new()?;
        std::io::copy(
            &mut File::open(std::env::var("REVIDE_ARCHIVE")?)?,
            &mut archive,
        )?;
        use std::io::Seek;
        archive.rewind()?;
        let version = std::env::var("REVIDE_VERSION")?;
        let staged = Staged::prepare(root.clone(), archive, &version)?;
        staged.install(false)?;
        let path = if cfg!(target_os = "macos") {
            "Contents/MacOS/revide"
        } else {
            "usr/bin/revide"
        };
        verify_version(&root.join(path), &version)
    }
}
