//! Workspace path policy and descriptor-relative reads for editor services.
//!
//! Callers choose their read/write grant and size limit. On Unix the descriptor
//! walk pins each directory while opening the next component without following links.

use std::{
    ffi::OsStr,
    fs,
    path::{Component, Path, PathBuf},
};
#[cfg(unix)]
use std::{fs::File, io::Read as _};

use anyhow::{Context as _, Result};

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
            let (matcher, _) = ignore::gitignore::Gitignore::new(directory.join(name));
            match matcher.matched_path_or_any_parents(path, is_dir) {
                ignore::Match::Ignore(_) => ignored = true,
                ignore::Match::Whitelist(_) => ignored = false,
                ignore::Match::None => {}
            }
        }
    }
    let mut builder = ignore::gitignore::GitignoreBuilder::new(root);
    builder.add(root.join(".git/info/exclude"));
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
        !agent_context_path_is_ignored(&normalized, root, is_dir),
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
    use nix::{
        fcntl::{openat, OFlag},
        sys::stat::Mode,
    };
    use std::os::fd::{AsRawFd, FromRawFd};

    let flags = OFlag::O_RDONLY
        | OFlag::O_CLOEXEC
        | OFlag::O_DIRECTORY
        | OFlag::O_NOFOLLOW
        | OFlag::O_NONBLOCK;
    let open = |parent, name: &OsStr| {
        openat(parent, name, flags, Mode::empty()).map(|fd| {
            // SAFETY: openat returned an owned descriptor and File takes sole ownership.
            unsafe { File::from_raw_fd(fd) }
        })
    };
    let mut directory = open(None, OsStr::new("/")).map_err(OpenDirectoryError::Root)?;
    for component in physical_workspace_root(root).components() {
        match component {
            Component::RootDir | Component::CurDir => continue,
            Component::Normal(name) => {
                directory = open(Some(directory.as_raw_fd()), name)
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
    use std::os::fd::{AsRawFd, FromRawFd};

    use nix::{
        fcntl::{openat, OFlag},
        sys::stat::Mode,
    };

    let mut components = relative.components().peekable();
    let mut opened_directory: Option<File> = None;
    while let Some(component) = components.next() {
        let Component::Normal(name) = component else {
            anyhow::bail!("workspace walker returned a non-normal path");
        };
        let final_component = components.peek().is_none();
        let mut flags = OFlag::O_RDONLY | OFlag::O_CLOEXEC | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK;
        if !final_component {
            flags |= OFlag::O_DIRECTORY;
        }
        let parent = opened_directory.as_ref().unwrap_or(directory);
        let descriptor = match openat(Some(parent.as_raw_fd()), name, flags, Mode::empty()) {
            Ok(descriptor) => descriptor,
            Err(_) => return Ok(None),
        };
        // SAFETY: `openat` returned a new descriptor and `File` becomes its sole owner.
        let file = unsafe { File::from_raw_fd(descriptor) };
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
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Ok(None);
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Ok(None);
    }
    Ok(String::from_utf8(bytes).ok())
}
