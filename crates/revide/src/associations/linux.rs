//! Ask the current desktop about plain text. Installation alone never changes defaults.

use super::Status;
use anyhow::{ensure, Context, Result};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

const MIME_TYPE: &str = "text/plain";
const DESKTOP_ID: &str = "revide.desktop";

fn xdg_mime(args: &[&str]) -> Result<String> {
    let out = Command::new("xdg-mime")
        .args(args)
        .arg(MIME_TYPE)
        .output()
        .context("Could not run xdg-mime. Install xdg-utils and try again.")?;
    ensure!(
        out.status.success(),
        "xdg-mime failed ({}). {}",
        out.status,
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

fn data_dirs() -> Vec<PathBuf> {
    let home = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")));
    let dirs = env::var_os("XDG_DATA_DIRS")
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    home.into_iter()
        .chain(env::split_paths(&dirs))
        .filter(|p| p.is_absolute())
        .collect()
}

fn desktop_entry(dirs: &[PathBuf], id: &str) -> Option<String> {
    if !id.ends_with(".desktop") || id.contains('/') {
        return None;
    }
    // A user override can hide the system installation. Never skip it to find a
    // more convenient launcher in a lower-priority directory.
    let path = dirs
        .iter()
        .map(|dir| dir.join("applications").join(id))
        .find(|path| path.is_file())?;
    fs::read_to_string(path).ok()
}

fn fields(entry: &str) -> Option<HashMap<&str, &str>> {
    let mut fields = HashMap::new();
    let mut main = false;
    for line in entry.lines().map(str::trim) {
        if line.starts_with('[') {
            main = line == "[Desktop Entry]";
            if main && !fields.is_empty() {
                return None;
            }
        } else if main && !line.is_empty() && !line.starts_with('#') {
            let (key, value) = line.split_once('=')?;
            if fields.insert(key.trim(), value.trim()).is_some() {
                return None;
            }
        }
    }
    Some(fields)
}

fn launcher_matches(entry: &str, path: &OsStr, running: &Path) -> Result<bool> {
    let fields = fields(entry).context("Reinstall Revide's desktop launcher (revide.desktop).")?;
    let field = |key: &str| fields.get(key).copied();
    // Accept the packaged command and its earlier form without --desktop.
    ensure!(
        field("Type") == Some("Application")
            && field("Name").is_some_and(|name| !name.is_empty())
            && field("Hidden").unwrap_or("false") == "false"
            && field("DBusActivatable").unwrap_or("false") == "false"
            && field("TryExec").unwrap_or("revide") == "revide"
            && matches!(
                field("Exec"),
                Some("revide --desktop -- %F" | "revide -- %F")
            )
            && field("MimeType").is_some_and(|types| types.split(';').any(|ty| ty == MIME_TYPE)),
        "Reinstall Revide's desktop launcher (revide.desktop) to open plain text."
    );
    let installed = env::split_paths(path)
        .map(|dir| dir.join("revide"))
        .find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
        .filter(|p| p.is_absolute())
        .context("Put the installed revide executable on your desktop's PATH.")?;
    Ok(installed.canonicalize()? == running.canonicalize()?)
}

fn installed_copy() -> Result<bool> {
    let entry = desktop_entry(&data_dirs(), DESKTOP_ID)
        .context("Install Revide with its desktop launcher (revide.desktop) first.")?;
    launcher_matches(
        &entry,
        &env::var_os("PATH").unwrap_or_default(),
        &env::current_exe()?,
    )
}

pub(super) fn status() -> Result<Status> {
    let id = xdg_mime(&["query", "default"])?;
    if id == DESKTOP_ID {
        let ours = installed_copy()?;
        let name = if ours {
            "Revide"
        } else {
            "Revide (another copy)"
        };
        return Ok(Status {
            current: Some(name.to_owned()),
            ours,
        });
    }
    let current = (!id.is_empty()).then(|| {
        desktop_entry(&data_dirs(), &id)
            .and_then(|entry| fields(&entry)?.get("Name").map(ToString::to_string))
            .unwrap_or(id)
    });
    Ok(Status {
        current,
        ours: false,
    })
}

fn make_default() -> Result<()> {
    ensure!(
        installed_copy()?,
        "Open the installed copy of Revide to change the default editor."
    );
    xdg_mime(&["default", DESKTOP_ID])?;
    ensure!(
        status()?.ours,
        "Your desktop didn't make Revide the default for plain text."
    );
    Ok(())
}

pub(super) fn set_default(complete: impl FnOnce(Result<()>) + Send + 'static) {
    std::thread::spawn(move || complete(make_default()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    const LAUNCHER: &str = include_str!("../../../../packaging/revide/revide.desktop");

    #[test]
    fn launcher_must_reach_the_running_copy() {
        let dir = tempfile::tempdir().unwrap();
        let exe = env::current_exe().unwrap();
        let path = dir.path().as_os_str();
        assert!(launcher_matches(LAUNCHER, path, &exe).is_err());
        symlink(&exe, dir.path().join("revide")).unwrap();
        assert!(launcher_matches(LAUNCHER, path, &exe).unwrap());

        let other = dir.path().join("other");
        fs::write(&other, "").unwrap();
        assert!(!launcher_matches(LAUNCHER, path, &other).unwrap());
        for entry in [
            LAUNCHER.replace("text/plain;", ""),
            LAUNCHER.replace("Exec=revide --", "Exec=other --"),
            format!("{LAUNCHER}\nHidden=true\n"),
            format!("{LAUNCHER}\nExec=other -- %F\n"),
        ] {
            assert!(launcher_matches(&entry, path, &exe).is_err());
        }
    }

    #[test]
    fn desktop_lookup_honors_user_overrides_and_ignores_action_groups() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = [dir.path().join("user"), dir.path().join("system")];
        let hidden = "[Desktop Entry]\nHidden=true\n[Desktop Action edit]\nName=Edit\n";
        for (dir, contents) in dirs.iter().zip([hidden, LAUNCHER]) {
            let apps = dir.join("applications");
            fs::create_dir_all(&apps).unwrap();
            fs::write(apps.join(DESKTOP_ID), contents).unwrap();
        }
        let entry = desktop_entry(&dirs, DESKTOP_ID).unwrap();
        let fields = fields(&entry).unwrap();
        assert_eq!(fields["Hidden"], "true");
        assert!(!fields.contains_key("Name"));
        assert_eq!(desktop_entry(&dirs, "../applications/revide.desktop"), None);
    }
}
