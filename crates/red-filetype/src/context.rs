//! The matcher never follows the path to the document. A local editor can
//! supply a few additional filesystem facts when needed by specific rules.

use std::borrow::Cow;
use std::env;
use std::fs;
use std::path::Path;

#[derive(Clone, Debug)]
pub struct Environment {
    pub cwd: String,
    pub home: Option<String>,
    pub xdg_config_home: Option<String>,
    pub gnupg_home: Option<String>,
    pub shell: String,
    pub term: String,
}

impl Default for Environment {
    fn default() -> Self {
        let normalized = |key| env::var(key).ok().map(|s| s.replace('\\', "/"));
        Self {
            cwd: env::current_dir()
                .unwrap_or_default()
                .to_string_lossy()
                .replace('\\', "/"),
            home: normalized("HOME").or_else(|| normalized("USERPROFILE")),
            xdg_config_home: normalized("XDG_CONFIG_HOME"),
            gnupg_home: normalized("GNUPGHOME"),
            shell: env::var("SHELL").unwrap_or_default(),
            term: env::var("TERM").unwrap_or_default(),
        }
    }
}

impl Environment {
    pub(super) fn variable(&self, key: &str) -> Option<&str> {
        match key {
            "HOME" => self.home.as_deref(),
            "XDG_CONFIG_HOME" => self.xdg_config_home.as_deref(),
            "GNUPGHOME" => self.gnupg_home.as_deref(),
            _ => None,
        }
    }

    pub fn normalize<'a>(&self, raw: &'a str) -> Cow<'a, str> {
        let mut result = if raw.contains('\\') {
            Cow::Owned(raw.replace('\\', "/"))
        } else {
            Cow::Borrowed(raw)
        };
        if let Some(home) = &self.home
            && let Some(tail) = result.strip_prefix('~')
        {
            result = Cow::Owned(format!("{home}{tail}"));
        }
        result
    }

    pub(super) fn absolute<'a>(&self, name: &'a str) -> Cow<'a, str> {
        if name.is_empty() || name.starts_with('/') || name.as_bytes().get(1) == Some(&b':') {
            return Cow::Borrowed(name);
        }
        Cow::Owned(format!("{}/{}", self.cwd.trim_end_matches('/'), name))
    }
}

/// Only the Local input mode can call these. Remote readers and tests can
/// provide facts for their own filesystem without touching the local host.
pub trait FileFacts {
    fn exists(&self, _path: &str) -> bool {
        false
    }
    fn executable(&self, _path: &str) -> bool {
        false
    }
    fn autoconf(&self, _path: &str) -> bool {
        false
    }
    fn hare_module(&self, _path: &str, _depth: usize) -> bool {
        false
    }
    fn udev_directory(&self, _path: &str) -> bool {
        false
    }
}

pub struct LocalFiles;

impl FileFacts for LocalFiles {
    fn exists(&self, path: &str) -> bool {
        Path::new(path).exists()
    }

    fn executable(&self, path: &str) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        }
        #[cfg(not(unix))]
        {
            Path::new(path).is_file()
                && Path::new(path).extension().is_some_and(|ext| {
                    matches!(
                        ext.to_string_lossy().to_ascii_lowercase().as_str(),
                        "exe" | "com" | "bat" | "cmd"
                    )
                })
        }
    }

    fn autoconf(&self, path: &str) -> bool {
        Path::new(path)
            .ancestors()
            .skip(1)
            .take(2)
            .any(|dir| dir.join("configure.ac").is_file())
    }

    fn hare_module(&self, path: &str, depth: usize) -> bool {
        fn contains_source(dir: &Path, depth: usize) -> bool {
            let Ok(files) = fs::read_dir(dir) else {
                return false;
            };
            files.flatten().any(|file| {
                file.file_name().to_string_lossy().ends_with(".ha")
                    || (depth > 0
                        && file.file_type().is_ok_and(|t| t.is_dir())
                        && contains_source(&file.path(), depth - 1))
            })
        }
        Path::new(path)
            .parent()
            .is_some_and(|dir| contains_source(dir, depth.min(32)))
    }

    fn udev_directory(&self, path: &str) -> bool {
        #[cfg(target_os = "linux")]
        {
            let Ok(config) = fs::read_to_string("/etc/udev/udev.conf") else {
                return false;
            };
            config.lines().any(|line| {
                let Some((key, value)) = line.split_once('=') else {
                    return false;
                };
                let Some(dir) = value
                    .trim_start()
                    .strip_prefix('"')
                    .and_then(|v| v.split_once('"'))
                else {
                    return false;
                };
                key.trim() == "udev_rules" && Path::new(path).parent() == Some(Path::new(dir.0))
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = path;
            false
        }
    }
}
