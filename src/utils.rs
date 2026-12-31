//! Small path helpers shared by configuration, buffers, and workspace-aware features.
//!
//! User-home expansion is explicit and fallible. Checkout discovery finds an ancestor
//! of a supplied path, while the editor workspace follows the current directory.

use std::{
    borrow::Cow,
    collections::HashSet,
    env, io,
    path::{Component, Path, PathBuf},
    time::Duration,
};

use path_absolutize::Absolutize;

use crate::local_paths::{local_place, real_place};

/// Returns the ASCII-lowercased extension for language and server selection.
pub fn normalized_extension(file: &str) -> Option<String> {
    Path::new(file)
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
}

/// The waits between tries to start a program that was just written.
///
/// Linux refuses to start a file that is open for writing ("Text file busy"). A process that
/// Red started while it wrote the file can hold it open for a moment longer.
pub const BUSY_PROGRAM_WAITS: [Duration; 5] = [
    Duration::from_millis(20),
    Duration::from_millis(40),
    Duration::from_millis(80),
    Duration::from_millis(160),
    Duration::from_millis(320),
];

/// Starts a program that Red may just have written.
pub(crate) async fn spawn_written_program(
    command: &mut tokio::process::Command,
) -> io::Result<tokio::process::Child> {
    for wait in BUSY_PROGRAM_WAITS {
        match command.spawn() {
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy => {
                tokio::time::sleep(wait).await;
            }
            result => return result,
        }
    }
    command.spawn()
}

pub fn expand_user_path(path: &str) -> anyhow::Result<PathBuf> {
    let Some(home) = home_dir() else {
        return Err(anyhow::anyhow!("home directory not found"));
    };

    expand_user_path_with_home(path, &home)
}

/// Undoes the encoding of a link, such as `%20` for a space.
pub(crate) fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex(bytes[index + 1]), hex(bytes[index + 2])) {
                out.push((hi << 4) | lo);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Expands a user path and makes it absolute without resolving symlinks.
///
/// Keeping the lexical path preserves the spelling the user opened while giving file
/// buffers a stable identity across workspace-relative and absolute open requests.
pub fn normalized_file_path(path: &str) -> anyhow::Result<PathBuf> {
    let path = expand_user_path(path)?;
    Ok(absolutize_file_path(&path)?.into_owned())
}

/// Returns whether two paths identify the same file.
///
/// Lexical equality also covers files that do not exist yet. When both paths exist,
/// filesystem identity additionally folds symlink, hard-link, and case aliases.
pub fn same_file_path(left: &Path, right: &Path) -> bool {
    let Ok(left) = absolutize_file_path(left) else {
        return false;
    };
    let Ok(right) = absolutize_file_path(right) else {
        return false;
    };

    left == right || is_same_existing_file(&left, &right)
}

/// Compares metadata only, because opening a named pipe would wait for another program.
#[cfg(unix)]
fn is_same_existing_file(left: &Path, right: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let identity = |path: &Path| {
        let metadata = std::fs::metadata(path).ok()?;
        Some((metadata.dev(), metadata.ino()))
    };
    identity(left).is_some_and(|left| identity(right) == Some(left))
}

#[cfg(not(unix))]
fn is_same_existing_file(left: &Path, right: &Path) -> bool {
    same_file::is_same_file(left, right).unwrap_or(false)
}

/// Tracks normalized file paths and physical aliases while loading a batch of buffers.
#[derive(Default)]
pub(crate) struct FileIdentities {
    paths: HashSet<PathBuf>,
    #[cfg(unix)]
    files: HashSet<(u64, u64)>,
}

impl FileIdentities {
    pub(crate) fn insert(&mut self, path: &Path) -> bool {
        if self.paths.contains(path) {
            return false;
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;

            if std::fs::metadata(path)
                .ok()
                .is_some_and(|metadata| !self.files.insert((metadata.dev(), metadata.ino())))
            {
                return false;
            }
        }

        #[cfg(not(unix))]
        if self
            .paths
            .iter()
            .any(|previous| same_file_path(previous, path))
        {
            return false;
        }

        self.paths.insert(path.to_path_buf())
    }
}

fn absolutize_file_path(path: &Path) -> io::Result<Cow<'_, Path>> {
    if path.is_absolute() {
        path.absolutize_from(path)
    } else {
        path.absolutize()
    }
}

pub fn expand_user_path_with_home(path: &str, home: &Path) -> anyhow::Result<PathBuf> {
    if path == "~" {
        return Ok(home.to_path_buf());
    }

    if let Some(rest) = path.strip_prefix("~/") {
        let mut path = home.to_path_buf();
        for component in rest.split('/').filter(|component| !component.is_empty()) {
            path.push(component);
        }
        return Ok(path);
    }

    if path.starts_with('~') {
        return Err(anyhow::anyhow!("unsupported home path {:?}", path));
    }

    Ok(PathBuf::from(path))
}

pub(crate) fn home_dir() -> Option<PathBuf> {
    env::var_os("HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("USERPROFILE").map(PathBuf::from))
}

/// Formats a file path as breadcrumb labels without changing its identity.
/// Working-directory-relative paths take precedence over home abbreviation.
/// This is lexical: missing files and symlink spellings are preserved.
pub(crate) fn breadcrumb_path_components(
    path: &Path,
    cwd: &Path,
    home: Option<&Path>,
) -> Vec<String> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    if cwd.is_absolute() {
        if let Some(relative) = strip_display_prefix(&absolute, cwd) {
            return display_components(relative);
        }
    }
    if let Some(relative) = home
        .filter(|home| home.is_absolute())
        .and_then(|home| strip_display_prefix(&absolute, home))
    {
        let mut parts = vec!["~".to_string()];
        parts.extend(display_components(relative));
        return parts;
    }
    display_components(&absolute)
}

fn strip_display_prefix<'a>(path: &'a Path, base: &Path) -> Option<&'a Path> {
    let mut components = path.components();
    for expected in base.components() {
        let actual = components.next()?;
        #[cfg(windows)]
        let matches = actual
            .as_os_str()
            .as_encoded_bytes()
            .eq_ignore_ascii_case(expected.as_os_str().as_encoded_bytes());
        #[cfg(not(windows))]
        let matches = actual == expected;
        if !matches {
            return None;
        }
    }
    Some(components.as_path())
}

fn display_components(path: &Path) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut has_prefix = false;
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Prefix(prefix) => {
                parts.push(prefix.as_os_str().to_string_lossy().into_owned());
                has_prefix = true;
            }
            Component::RootDir if has_prefix => {
                parts.last_mut().unwrap().push(std::path::MAIN_SEPARATOR);
            }
            component => parts.push(component.as_os_str().to_string_lossy().into_owned()),
        }
    }
    parts
}

/// The `.git` of a folder.
pub(crate) enum Marker {
    None,
    /// The file or folder that it is, or that it leads to as a link.
    Local(PathBuf),
    /// A link to a place that Red doesn't pick by itself.
    Elsewhere,
}

pub(crate) fn git_marker(folder: &Path) -> Marker {
    let marker = folder.join(".git");
    match marker.symlink_metadata() {
        Err(_) => Marker::None,
        Ok(metadata) if !metadata.is_symlink() => Marker::Local(marker),
        Ok(_) => match local_place(Path::new(".git"), &real_place(folder)) {
            Some(place) if place.exists() => Marker::Local(place),
            Some(_) => Marker::None,
            None => Marker::Elsewhere,
        },
    }
}

/// Finds the closest enclosing checkout, including worktrees with a `.git` file.
pub(crate) fn git_checkout_root(directory: &Path) -> Option<&Path> {
    directory
        .ancestors()
        .find(|ancestor| !matches!(git_marker(ancestor), Marker::None))
}

/// The Git directory of a checkout, if it is local.
///
/// Reads the file exactly as Git does. With spaces around it, for example, a path can name
/// another place.
pub(crate) fn git_directory(checkout: &Path) -> Option<PathBuf> {
    let Marker::Local(marker) = git_marker(checkout) else {
        return None;
    };
    if marker.is_dir() {
        return Some(marker);
    }
    let pointer = read_pointer(&marker)?;
    let target = pointer
        .strip_prefix("gitdir: ")
        .filter(|target| !target.is_empty())?;
    local_place(Path::new(target), &real_place(checkout))
}

/// What the worktrees of a repository share, if it is local.
pub(crate) fn git_common_directory(git_directory: &Path) -> Option<PathBuf> {
    match git_directory.join("commondir").symlink_metadata() {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Some(git_directory.to_owned());
        }
        Err(_) => return None,
    }
    let directory = real_place(git_directory);
    let target = read_pointer(&local_place(Path::new("commondir"), &directory)?)?;
    local_place(Path::new(&target), &directory)
}

/// The text of a `.git` file or a `commondir`, without the line break at the end.
fn read_pointer(file: &Path) -> Option<String> {
    if !file.is_file() {
        return None;
    }
    let mut text = std::fs::read_to_string(file).ok()?;
    text.truncate(text.trim_end_matches(['\r', '\n']).len());
    Some(text).filter(|text| !text.is_empty())
}

/// Whether Git may run in `directory`, and its exclude lists count: every repository that
/// Git can find from there is local. Also true without one.
///
/// Git starts from the real place of a folder, which can have other folders above it than
/// the path as it is written.
pub(crate) fn git_stays_local(directory: &Path) -> bool {
    let Ok(directory) = std::path::absolute(directory) else {
        return false;
    };
    let place = real_place(&directory);
    repositories_stay_local(&place) && (place == directory || repositories_stay_local(&directory))
}

/// Git goes on to the next folder up when a `.git` is not a repository, so all of them
/// count. A folder without a `.git` can be a repository itself. In a checkout, that is
/// only a part of the project.
fn repositories_stay_local(directory: &Path) -> bool {
    let mut in_checkout = false;
    directory.ancestors().all(|folder| {
        if !matches!(git_marker(folder), Marker::None) {
            in_checkout = true;
            return has_local_repository(folder);
        }
        // A `HEAD` can be a link that names a branch without commits.
        let has = |part: &str| folder.join(part).symlink_metadata().is_ok();
        let is_repository = has("HEAD") && (has("commondir") || has("objects"));
        !is_repository || (in_checkout && git_common_directory(folder).is_some())
    })
}

/// Whether `folder` is a checkout with a local repository, or none at all.
pub(crate) fn is_local_checkout(folder: &Path) -> bool {
    matches!(git_marker(folder), Marker::None) || has_local_repository(folder)
}

fn has_local_repository(checkout: &Path) -> bool {
    git_directory(checkout)
        .and_then(|directory| git_common_directory(&directory))
        .is_some()
}

/// Prefer the whole checkout over a nested language project. A language
/// server can fall back to the editor cwd, even for a file outside it.
pub(crate) fn file_workspace_root(
    directory: &Path,
    language_root: impl FnOnce() -> Option<PathBuf>,
) -> PathBuf {
    git_checkout_root(directory)
        .map(Path::to_owned)
        .or_else(|| language_root().filter(|root| directory.starts_with(root)))
        .unwrap_or_else(|| directory.to_owned())
}

/// Get the current working directory
pub fn get_workspace_path() -> PathBuf {
    env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from("."))
}

/// Convert to URI format (file:///path/to/workspace)
pub fn get_workspace_uri() -> String {
    format!("file://{}", get_workspace_path().display()).replace("\\", "/")
}

/// Replace control and bidirectional characters so untrusted text stays on one safe line.
pub(crate) fn clean(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() || matches!(c,'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

#[must_use]
pub fn find_executable(command: &str) -> Option<PathBuf> {
    find_executable_with_path(command, None)
}

pub(crate) fn find_executable_with_path(command: &str, path: Option<&str>) -> Option<PathBuf> {
    let command = Path::new(command);
    if command.components().count() > 1 {
        return is_executable(command).then(|| command.to_path_buf());
    }
    path.map(std::ffi::OsString::from)
        .or_else(|| std::env::var_os("PATH"))
        .and_then(|path| {
            std::env::split_paths(&path)
                .find_map(|directory| find_in_directory(&directory, command))
        })
}

#[cfg(not(windows))]
fn find_in_directory(directory: &Path, command: &Path) -> Option<PathBuf> {
    let candidate = directory.join(command);
    is_executable(&candidate).then_some(candidate)
}

#[cfg(windows)]
fn find_in_directory(directory: &Path, command: &Path) -> Option<PathBuf> {
    let candidate = directory.join(command);
    if is_executable(&candidate) {
        return Some(candidate);
    }
    if candidate.extension().is_some() {
        return None;
    }
    std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
        .split(';')
        .filter(|extension| !extension.is_empty())
        .map(|extension| directory.join(format!("{}{}", command.to_string_lossy(), extension)))
        .find(|path| is_executable(path))
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;

        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `//tmp/x` is the same place as `/tmp/x` here, written like a share.
    #[cfg(unix)]
    #[test]
    fn a_git_file_names_a_local_repository() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().canonicalize().unwrap();
        let (checkout, git) = (folder.join("checkout"), folder.join("repo/worktrees/one"));
        let source = checkout.join("src");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&git).unwrap();
        assert!(git_stays_local(&source), "no repository");

        let point_to = |target: &str| {
            std::fs::write(checkout.join(".git"), format!("gitdir: {target}\n")).unwrap();
        };
        for own in ["../repo/worktrees/one", git.to_str().unwrap()] {
            point_to(own);
            assert!(git_directory(&checkout).unwrap().is_dir(), "{own}");
            assert!(git_stays_local(&source), "{own}");
        }
        std::fs::write(git.join("commondir"), "../..\n").unwrap();
        assert!(git_stays_local(&source));

        std::fs::write(git.join("commondir"), format!("/{}\n", folder.display())).unwrap();
        assert_eq!(git_common_directory(&git), None);
        assert!(!git_stays_local(&source));

        std::fs::remove_file(git.join("commondir")).unwrap();
        point_to(&format!("/{}", git.display()));
        assert_eq!(git_directory(&checkout), None);
        assert!(!git_stays_local(&source));

        // Git goes on to the checkout around a `.git` that is no repository.
        std::fs::create_dir(source.join(".git")).unwrap();
        assert!(!git_stays_local(&source));
        point_to(git.to_str().unwrap());
        assert!(git_stays_local(&source));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_doesnt_hide_the_repository_around_a_folder() {
        use std::os::unix::fs::symlink;

        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().canonicalize().unwrap();
        let (checkout, git) = (folder.join("checkout"), folder.join("git"));
        std::fs::create_dir_all(checkout.join("src")).unwrap();
        std::fs::create_dir(&git).unwrap();
        let link = folder.join("link");
        symlink(checkout.join("src"), &link).unwrap();
        for (slash, is_local) in [("", true), ("/", false)] {
            let pointer = format!("gitdir: {slash}{}\n", git.display());
            std::fs::write(checkout.join(".git"), pointer).unwrap();
            assert_eq!(git_stays_local(&link), is_local, "{slash}");
        }

        // The other way around, the path as it is written counts, too.
        std::fs::remove_file(checkout.join(".git")).unwrap();
        assert!(git_stays_local(&link));
        std::fs::write(folder.join(".git"), format!("gitdir: /{}\n", git.display())).unwrap();
        assert!(!git_stays_local(&link));
    }

    #[cfg(unix)]
    #[test]
    fn links_to_a_repository_count_as_the_place_they_lead_to() {
        use std::os::unix::fs::symlink;

        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().canonicalize().unwrap();
        let (checkout, git) = (folder.join("checkout"), folder.join("git"));
        std::fs::create_dir(&checkout).unwrap();
        std::fs::create_dir(&git).unwrap();
        let marker = checkout.join(".git");
        for (slash, is_local) in [("", true), ("/", false)] {
            let target = format!("{slash}{}", git.display());
            symlink(&target, &marker).unwrap();
            assert_eq!(git_checkout_root(&checkout), Some(&*checkout));
            assert_eq!(is_local_checkout(&checkout), is_local, "{target}");
            assert_eq!(git_stays_local(&checkout), is_local, "{target}");
            std::fs::remove_file(&marker).unwrap();

            // In the middle of a path that the file names.
            symlink(&target, checkout.join("middle")).unwrap();
            std::fs::write(&marker, "gitdir: middle/inner\n").unwrap();
            assert_eq!(is_local_checkout(&checkout), is_local, "{target}");
            std::fs::remove_file(checkout.join("middle")).unwrap();
            std::fs::remove_file(&marker).unwrap();

            std::fs::create_dir(&marker).unwrap();
            std::fs::write(git.join("text"), "../../git\n").unwrap();
            symlink(format!("{target}/text"), marker.join("commondir")).unwrap();
            assert_eq!(is_local_checkout(&checkout), is_local, "{target}");
            std::fs::remove_dir_all(&marker).unwrap();
        }
        // A link that leads nowhere is no repository.
        symlink("missing", &marker).unwrap();
        assert_eq!(git_checkout_root(&checkout), None);
        assert!(git_stays_local(&checkout));
    }

    /// Git takes everything after `gitdir: `, up to the line break at the end.
    #[cfg(unix)]
    #[test]
    fn a_git_file_is_read_as_git_reads_it() {
        let folder = tempfile::tempdir().unwrap();
        let checkout = folder.path().canonicalize().unwrap();
        let other = format!("/{}\n", checkout.display());
        for name in [" decoy", "\u{2003}decoy", "decoy ", "decoy\nmore"] {
            for (place, common) in [(name, &*other), ("decoy", "..\n")] {
                std::fs::create_dir_all(checkout.join(place)).unwrap();
                std::fs::write(checkout.join(place).join("commondir"), common).unwrap();
            }
            std::fs::write(checkout.join(".git"), format!("gitdir: {name}\r\n")).unwrap();
            assert!(!is_local_checkout(&checkout), "{name:?}");
            std::fs::remove_dir_all(checkout.join(name)).unwrap();
        }
        for no_repository in ["gitdir:decoy\n", "gitdir: \n", "", "decoy\n"] {
            std::fs::write(checkout.join(".git"), no_repository).unwrap();
            assert_eq!(git_directory(&checkout), None, "{no_repository:?}");
        }
    }

    #[test]
    fn a_folder_of_a_project_is_no_repository() {
        let project = tempfile::tempdir().unwrap();
        let folder = project.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        std::fs::create_dir(project.path().join(".git")).unwrap();
        std::fs::write(folder.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        assert!(git_stays_local(&folder), "one file");
        for part in ["objects", "commondir"] {
            std::fs::write(folder.join(part), "../.git\n").unwrap();
            assert!(!git_stays_local(&folder), "{part}");
            assert!(git_stays_local(project.path()));
            std::fs::remove_file(folder.join(part)).unwrap();
        }
        std::fs::write(folder.join("commondir"), b"\xff\n").unwrap();
        assert_eq!(git_common_directory(&folder), None);
        std::fs::remove_file(folder.join("commondir")).unwrap();

        // Worktrees can be in the folder of the repository that they belong to.
        std::fs::create_dir(folder.join("objects")).unwrap();
        let worktree = folder.join("one");
        std::fs::create_dir_all(folder.join("worktrees/one")).unwrap();
        std::fs::create_dir(&worktree).unwrap();
        std::fs::write(worktree.join(".git"), "gitdir: ../worktrees/one\n").unwrap();
        std::fs::write(folder.join("worktrees/one/commondir"), "../..\n").unwrap();
        assert!(git_stays_local(&worktree));
    }

    #[test]
    fn file_workspace_prefers_the_nearest_checkout_including_worktrees() {
        let repo = tempfile::tempdir().unwrap();
        let nested = repo.path().join("nested");
        let src = nested.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir(repo.path().join(".git")).unwrap();
        std::fs::write(nested.join(".git"), "gitdir: elsewhere").unwrap();
        assert_eq!(file_workspace_root(&src, || unreachable!()), nested);
    }

    #[test]
    fn file_workspace_uses_only_a_containing_language_root() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        let src = project.join("src");
        assert_eq!(file_workspace_root(&src, || Some(project.clone())), project);
        assert_eq!(
            file_workspace_root(&src, || Some(tmp.path().join("pro"))),
            src
        );
        assert_eq!(file_workspace_root(&src, || None), src);
    }

    #[test]
    fn breadcrumbs_prefer_cwd_then_home_and_match_whole_components() {
        let root = std::env::temp_dir();
        let home = root.join("breadcrumb-home");
        let cwd = home.join("project");
        let format = |path: &Path| breadcrumb_path_components(path, &cwd, Some(&home));
        assert_eq!(format(&cwd.join("src/main.rs")), ["src", "main.rs"]);
        assert_eq!(format(Path::new("src/main.rs")), ["src", "main.rs"]);
        assert_eq!(
            format(&home.join("other/main.rs")),
            ["~", "other", "main.rs"]
        );
        assert_eq!(format(&home), ["~"]);
        assert_ne!(format(&root.join("breadcrumb-home-other/main.rs"))[0], "~");
        assert_eq!(
            breadcrumb_path_components(&home.join("main.rs"), &cwd, None),
            display_components(&home.join("main.rs"))
        );
        assert_eq!(
            format(&home.join("missing/日本語.rs")),
            ["~", "missing", "日本語.rs"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn breadcrumbs_preserve_unix_roots_and_backslashes_in_names() {
        assert_eq!(
            breadcrumb_path_components(Path::new("/var/data/a\\b.rs"), Path::new("/work"), None),
            ["/", "var", "data", "a\\b.rs"]
        );
    }

    #[cfg(windows)]
    #[test]
    fn breadcrumbs_handle_windows_drives_unc_and_home_case() {
        let cwd = Path::new(r"C:\Users\Alice\project");
        let home = Some(Path::new(r"C:\Users\Alice"));
        assert_eq!(
            breadcrumb_path_components(Path::new(r"c:\users\ALICE\other\main.rs"), cwd, home),
            ["~", "other", "main.rs"]
        );
        assert_eq!(
            breadcrumb_path_components(Path::new(r"D:\src\main.rs"), cwd, home),
            ["D:\\", "src", "main.rs"]
        );
        assert_eq!(
            breadcrumb_path_components(Path::new(r"\\server\share\src\main.rs"), cwd, home),
            ["\\\\server\\share\\", "src", "main.rs"]
        );
    }

    #[test]
    fn expands_bare_tilde_to_home() {
        let home = PathBuf::from("/tmp/red-home");

        assert_eq!(expand_user_path_with_home("~", &home).unwrap(), home);
    }

    #[test]
    fn expands_tilde_slash_under_home() {
        let home = PathBuf::from("/tmp/red-home");

        assert_eq!(
            expand_user_path_with_home("~/config.toml", &home).unwrap(),
            home.join("config.toml")
        );
        assert_eq!(
            expand_user_path_with_home("~/nested/config.toml", &home).unwrap(),
            home.join("nested").join("config.toml")
        );
    }

    #[test]
    fn leaves_non_tilde_paths_unchanged() {
        let home = PathBuf::from("/tmp/red-home");

        assert_eq!(
            expand_user_path_with_home("src/main.rs", &home).unwrap(),
            PathBuf::from("src/main.rs")
        );
    }

    #[test]
    fn normalizes_relative_file_paths_without_resolving_symlinks() {
        let relative = PathBuf::from("src/main.rs");

        assert_eq!(
            normalized_file_path(relative.to_str().unwrap()).unwrap(),
            std::env::current_dir().unwrap().join(relative)
        );
    }

    #[test]
    fn matches_relative_and_absolute_file_paths() {
        let relative = Path::new("src/main.rs");
        let absolute = std::env::current_dir().unwrap().join(relative);

        assert!(same_file_path(relative, &absolute));
    }

    #[test]
    fn absolute_file_paths_preserve_parent_normalization_and_identity() {
        let root = std::env::current_dir().unwrap();
        let expected = root.join("folder").join("main.rs");
        let path = root
            .join("folder")
            .join("nested")
            .join("..")
            .join("main.rs");

        assert_eq!(
            normalized_file_path(path.to_str().unwrap()).unwrap(),
            expected
        );
        assert!(same_file_path(&path, &expected));
    }

    #[cfg(unix)]
    #[test]
    fn matches_symlink_aliases_without_rewriting_the_path() {
        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("original.rs");
        let alias = directory.path().join("alias.rs");
        std::fs::write(&original, "fn main() {}\n").unwrap();
        std::os::unix::fs::symlink(&original, &alias).unwrap();

        assert!(same_file_path(&original, &alias));
        assert_eq!(
            normalized_file_path(alias.to_str().unwrap()).unwrap(),
            alias
        );
    }

    #[test]
    fn rejects_other_users_home_syntax() {
        let home = PathBuf::from("/tmp/red-home");

        assert!(expand_user_path_with_home("~other/config.toml", &home).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn executable_discovery_rejects_non_executable_files() {
        let directory = tempfile::tempdir().unwrap();
        let command = directory.path().join("codex");
        std::fs::write(&command, "not executable").unwrap();
        std::fs::set_permissions(&command, {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::Permissions::from_mode(0o644)
        })
        .unwrap();

        assert!(find_executable(command.to_str().unwrap()).is_none());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_program_starts_as_soon_as_nobody_has_it_open_for_writing() {
        use std::{io::Write as _, os::unix::fs::OpenOptionsExt as _};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("program");
        let mut options = std::fs::OpenOptions::new();
        let mut file = options
            .write(true)
            .create(true)
            .mode(0o755)
            .open(&path)
            .unwrap();
        file.write_all(b"#!/bin/sh\nexit 7\n").unwrap();

        let mut command = tokio::process::Command::new(&path);
        let busy = spawn_written_program(&mut command).await.unwrap_err();
        assert_eq!(busy.kind(), io::ErrorKind::ExecutableFileBusy);

        let closed = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            drop(file);
        });
        let mut child = spawn_written_program(&mut command).await.unwrap();
        assert_eq!(child.wait().await.unwrap().code(), Some(7));
        closed.await.unwrap();
    }
}
