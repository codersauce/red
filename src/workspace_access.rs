//! Workspace path policy and descriptor-relative reads for editor services.
//!
//! Callers choose their read/write grant and size limit. On Unix the descriptor
//! walk pins each directory while opening the next component without following links.

#[cfg(unix)]
use crate::file_io::unix::{open_at, Open};
#[cfg(unix)]
use std::fs::File;
use std::{
    ffi::OsStr,
    fs,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context as _, Result};

use crate::{
    local_walk::local_list,
    utils::{git_marker, Marker},
};

/// Version-control metadata directories that automated tools never read or write.
const VCS_METADATA_DIRS: [&str; 4] = [".git", ".hg", ".jj", ".svn"];

fn lowercase_normal_components(relative: &Path) -> Vec<String> {
    relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(value) => Some(value.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect()
}

/// Returns whether a workspace-relative path lies inside version-control metadata.
pub(crate) fn is_vcs_metadata_path(relative: &Path) -> bool {
    lowercase_normal_components(relative)
        .iter()
        .any(|component| VCS_METADATA_DIRS.contains(&component.as_str()))
}

/// Returns whether a workspace-relative path is a control or secret path that
/// automated edits must never write, such as Git hooks or task runners.
pub(crate) fn is_protected_workspace_path(relative: &Path) -> bool {
    let components = lowercase_normal_components(relative);
    components.iter().any(|component| {
        VCS_METADATA_DIRS.contains(&component.as_str())
            || component == ".ssh"
            || component == ".red"
            || component == "red.toml"
            || component.starts_with(".env")
    }) || components.windows(2).any(|parts| {
        parts[0] == ".vscode" && (parts[1] == "tasks.json" || parts[1] == "launch.json")
    })
}

pub(crate) fn agent_context_path_is_sensitive(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(OsStr::to_str) else {
        return true;
    };
    let name = name.to_ascii_lowercase();
    name == ".env"
        || name.starts_with(".env.")
        || name.contains("secret")
        || name.contains("credential")
        || matches!(name.as_str(), "id_rsa" | "id_ed25519")
        || matches!(
            path.extension()
                .and_then(OsStr::to_str)
                .map(|extension| extension.to_ascii_lowercase())
                .as_deref(),
            Some("pem" | "key" | "p12" | "pfx")
        )
}

pub(crate) fn agent_context_path_is_ignored(path: &Path, root: &Path, is_dir: bool) -> bool {
    let mut ignored = false;
    let mut directories = path
        .parent()
        .into_iter()
        .flat_map(Path::ancestors)
        .take_while(|directory| directory.starts_with(root))
        .collect::<Vec<_>>();
    directories.reverse();
    for directory in directories {
        for name in [".gitignore", ".ignore"] {
            let Some(list) = local_list(directory, name) else {
                continue;
            };
            let mut builder = ignore::gitignore::GitignoreBuilder::new(directory);
            builder.add(list);
            let Ok(matcher) = builder.build() else {
                continue;
            };
            match matcher.matched_path_or_any_parents(path, is_dir) {
                ignore::Match::Ignore(_) => ignored = true,
                ignore::Match::Whitelist(_) => ignored = false,
                ignore::Match::None => {}
            }
        }
    }
    let mut builder = ignore::gitignore::GitignoreBuilder::new(root);
    if let Marker::Local(git) = git_marker(root) {
        builder.add(git.join("info/exclude"));
    }
    if let Ok(exclude) = builder.build() {
        match exclude.matched_path_or_any_parents(path, is_dir) {
            ignore::Match::Ignore(_) => ignored = true,
            ignore::Match::Whitelist(_) => ignored = false,
            ignore::Match::None => {}
        }
    }
    ignored
}

pub(crate) fn resolve_agent_tool_path(root: &Path, path: &str) -> anyhow::Result<PathBuf> {
    resolve_agent_tool_path_with_policy(root, path, /*allow_sensitive_paths*/ false)
}

pub(crate) fn resolve_agent_tool_path_with_policy(
    root: &Path,
    path: &str,
    allow_sensitive_paths: bool,
) -> anyhow::Result<PathBuf> {
    resolve_agent_tool_path_kind(root, path, /*is_dir*/ false, allow_sensitive_paths)
}

pub(crate) fn resolve_agent_tool_path_kind(
    root: &Path,
    path: &str,
    is_dir: bool,
    allow_sensitive_paths: bool,
) -> anyhow::Result<PathBuf> {
    resolve_agent_path(root, path, |_| is_dir, allow_sensitive_paths)
}

/// For a path in the workspace that can be a file or a directory.
pub(crate) fn resolve_agent_file_or_directory(
    root: &Path,
    path: &str,
    allow_sensitive_paths: bool,
) -> anyhow::Result<PathBuf> {
    resolve_agent_path(root, path, Path::is_dir, allow_sensitive_paths)
}

fn resolve_agent_path(
    root: &Path,
    path: &str,
    is_dir: impl FnOnce(&Path) -> bool,
    allow_sensitive_paths: bool,
) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(!path.is_empty(), "editor tool path cannot be empty");
    let path = Path::new(path);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            std::path::Component::RootDir => normalized.push(component.as_os_str()),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                anyhow::ensure!(normalized.pop(), "agent path escapes filesystem root");
            }
            std::path::Component::Normal(value) => normalized.push(value),
        }
    }
    anyhow::ensure!(
        normalized.starts_with(root),
        "agent path {} is outside workspace {}",
        normalized.display(),
        root.display()
    );
    let mut current = root.to_path_buf();
    for component in normalized.strip_prefix(root)?.components() {
        current.push(component.as_os_str());
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                anyhow::bail!(
                    "agent path contains symlink component: {}",
                    current.display()
                )
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => return Err(error.into()),
        }
    }
    anyhow::ensure!(
        !is_vcs_metadata_path(normalized.strip_prefix(root)?),
        "editor tool path is inside version-control metadata"
    );
    anyhow::ensure!(
        allow_sensitive_paths || !agent_context_path_is_sensitive(&normalized),
        "editor tool path is a sensitive file; set [agent] allow_sensitive_paths = true to opt in"
    );
    anyhow::ensure!(
        !agent_context_path_is_ignored(&normalized, root, is_dir(&normalized)),
        "editor tool path is ignored by the workspace"
    );
    Ok(normalized)
}

/// Rejects agent writes to control or secret paths before any buffer changes, so
/// a refused write never leaves a dirty buffer that a later user save could persist.
pub(crate) fn ensure_agent_writable_path(root: &Path, path: &Path) -> anyhow::Result<()> {
    let relative = path.strip_prefix(root)?;
    anyhow::ensure!(
        !is_protected_workspace_path(relative),
        "editor tool cannot write protected control or secret path {}",
        relative.display()
    );
    Ok(())
}

pub(crate) fn validate_workspace_root(root: &Path) -> Result<()> {
    anyhow::ensure!(root.is_absolute(), "workspace root must be absolute");
    let inspected = physical_workspace_root(root);
    for ancestor in inspected.ancestors() {
        let metadata =
            std::fs::symlink_metadata(ancestor).context("failed to inspect workspace root")?;
        anyhow::ensure!(
            !metadata.file_type().is_symlink(),
            "workspace root cannot contain a symlink"
        );
    }
    anyhow::ensure!(
        std::fs::symlink_metadata(inspected)?.is_dir(),
        "workspace root must be a directory"
    );
    Ok(())
}

pub(crate) fn physical_workspace_root(root: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        for (alias, target) in [
            (Path::new("/var"), Path::new("/private/var")),
            (Path::new("/tmp"), Path::new("/private/tmp")),
            (Path::new("/etc"), Path::new("/private/etc")),
        ] {
            if let Ok(suffix) = root.strip_prefix(alias) {
                return target.join(suffix);
            }
        }
    }
    root.to_path_buf()
}

#[cfg(unix)]
#[derive(Debug, thiserror::Error)]
pub(crate) enum OpenDirectoryError {
    #[error("failed to safely open filesystem root")]
    Root(#[source] nix::errno::Errno),
    #[error("failed to safely open workspace root component")]
    Component(#[source] nix::errno::Errno),
    #[error("workspace root contains a non-normal path component")]
    InvalidComponent,
}

#[cfg(unix)]
pub(crate) fn open_workspace_directory(root: &Path) -> Result<File, OpenDirectoryError> {
    let mut directory =
        open_at(None, OsStr::new("/"), Open::Directory).map_err(OpenDirectoryError::Root)?;
    for component in physical_workspace_root(root).components() {
        match component {
            Component::RootDir | Component::CurDir => continue,
            Component::Normal(name) => {
                directory = open_at(Some(&directory), name, Open::Directory)
                    .map_err(OpenDirectoryError::Component)?;
            }
            Component::ParentDir | Component::Prefix(_) => {
                return Err(OpenDirectoryError::InvalidComponent)
            }
        }
    }
    Ok(directory)
}

#[cfg(unix)]
fn open_workspace_file_at(directory: &File, relative: &Path) -> Result<Option<File>> {
    let mut components = relative.components().peekable();
    let mut opened_directory: Option<File> = None;
    while let Some(component) = components.next() {
        let Component::Normal(name) = component else {
            anyhow::bail!("workspace walker returned a non-normal path");
        };
        let final_component = components.peek().is_none();
        let how = if final_component {
            Open::Read
        } else {
            Open::Directory
        };
        let parent = opened_directory.as_ref().unwrap_or(directory);
        let Ok(file) = open_at(Some(parent), name, how) else {
            return Ok(None);
        };
        if final_component {
            return Ok(Some(file));
        }
        opened_directory = Some(file);
    }
    Ok(None)
}

#[cfg(unix)]
pub(crate) fn read_workspace_file(
    root: &Path,
    relative: &str,
    limit: usize,
) -> Result<Option<String>> {
    read_file_at(&open_workspace_directory(root)?, relative, limit)
}

/// Read through the same no-symlink descriptor walk used by workspace search.
pub(crate) fn read_inline_workspace_file(
    root: &Path,
    relative: &str,
    limit: usize,
) -> Result<Option<String>> {
    #[cfg(unix)]
    {
        InlineWorkspaceReader::new(root)?.read(relative, limit)
    }
    #[cfg(not(unix))]
    {
        let _ = (root, relative, limit);
        anyhow::bail!("safe on-disk inline context reads are unavailable on this platform")
    }
}

/// A validated directory handle that confines every search read with `openat`.
#[cfg(unix)]
pub(crate) struct InlineWorkspaceReader {
    directory: File,
}

#[cfg(unix)]
impl InlineWorkspaceReader {
    pub(crate) fn new(root: &Path) -> Result<Self> {
        validate_workspace_root(root)?;
        Ok(Self {
            directory: open_workspace_directory(root)?,
        })
    }

    pub(crate) fn read(&self, relative: &str, limit: usize) -> Result<Option<String>> {
        Ok(read_file_at(&self.directory, relative, limit)?.filter(|s| !s.contains('\0')))
    }
}

#[cfg(unix)]
fn read_file_at(directory: &File, relative: &str, limit: usize) -> Result<Option<String>> {
    let Some(file) = open_workspace_file_at(directory, Path::new(relative))? else {
        return Ok(None);
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Ok(None);
    }
    let Some(bytes) = crate::file_io::read_bounded_bytes(file, metadata.len(), limit as u64)?
    else {
        return Ok(None);
    };
    Ok(String::from_utf8(bytes).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `//tmp/x` is the same place as `/tmp/x` here, written like a share.
    #[cfg(unix)]
    #[test]
    fn the_agent_uses_only_a_local_exclude_list() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().canonicalize().unwrap();
        let (root, git) = (folder.join("root"), folder.join("git"));
        fs::create_dir(&root).unwrap();
        fs::create_dir_all(git.join("info")).unwrap();
        fs::write(git.join("info/exclude"), "listed\n").unwrap();
        for (slash, is_ignored) in [("", true), ("/", false)] {
            let target = format!("{slash}{}", git.display());
            std::os::unix::fs::symlink(target, root.join(".git")).unwrap();
            let listed = root.join("listed");
            assert_eq!(
                agent_context_path_is_ignored(&listed, &root, false),
                is_ignored
            );
            fs::remove_file(root.join(".git")).unwrap();
            for name in [".gitignore", ".ignore"] {
                let target = format!("{slash}{}/info/exclude", git.display());
                std::os::unix::fs::symlink(target, root.join(name)).unwrap();
                assert_eq!(
                    agent_context_path_is_ignored(&listed, &root, false),
                    is_ignored
                );
                fs::remove_file(root.join(name)).unwrap();
            }
        }
    }

    #[test]
    fn a_file_or_directory_has_to_be_in_the_workspace() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let looked = |_: &Path| -> bool { panic!("only for a path in the workspace") };
        for path in ["//host.example/share/plugin", "../plugin", "/plugin"] {
            assert!(
                resolve_agent_path(&root, path, looked, false).is_err(),
                "{path}"
            );
        }

        fs::create_dir(root.join("plugin")).unwrap();
        let inside = resolve_agent_file_or_directory(&root, "plugin", false).unwrap();
        assert_eq!(inside, root.join("plugin"));
        fs::write(root.join(".gitignore"), "plugin/\n").unwrap();
        assert!(resolve_agent_file_or_directory(&root, "plugin", false).is_err());
    }
}
