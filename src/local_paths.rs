//! Which paths Red reads by itself: those on this computer, and on the network share
//! that the project is on. The user can open files anywhere.

use std::{
    borrow::Cow,
    ffi::OsString,
    io,
    path::{Component, Path, PathBuf, Prefix},
};

/// As in Git and in most systems.
const MAX_LINKS: usize = 32;

/// `path`, as seen from `base`, if it is on this computer or on the share of `base`.
pub(crate) fn local_path(path: &Path, base: &Path) -> Option<PathBuf> {
    let (path, base) = (&*plain(path), &*plain(base));
    let joined = base.join(path);
    let on_own_share = |path: &Path| share(path).is_some_and(|own| Some(own) == share(base));
    // `//server/share`, where Windows takes both slashes in any mix, and `\??\`,
    // which can stand for the same. Such a path has to name the share itself.
    let text = path.to_string_lossy();
    let mut start = text.chars();
    let mut slash = || matches!(start.next(), Some('/' | '\\'));
    if slash() && slash() && !on_own_share(path) || text.starts_with(r"\??\") {
        return None;
    }
    let local = match other_than_drive(&joined) {
        None => true,
        // Such as a disk without a letter, if `base` is there.
        Some(prefix @ Prefix::Verbatim(_)) => Some(prefix) == other_than_drive(base),
        Some(_) => on_own_share(&joined),
    };
    local.then_some(joined)
}

/// Where `path` leads, as seen from the real folder `base`, if it and all links on the way
/// stay in the places of [`local_path`]. Looks at each link before going on, so it reads
/// nothing in other places. What doesn't exist counts as no link.
pub(crate) fn local_place(path: &Path, base: &Path) -> Option<PathBuf> {
    let mut links = 0;
    let (mut place, mut rest) = steps(path, base)?;
    while let Some(name) = rest.pop() {
        if name == ".." {
            place.pop();
            continue;
        }
        let next = place.join(&name);
        match next.symlink_metadata() {
            Ok(metadata) if metadata.is_symlink() => {
                links += 1;
                // Not every program takes the `..` after a link for the same folder.
                if links > MAX_LINKS || rest.iter().any(|name| name == "..") {
                    return None;
                }
                let (start, target) = steps(&std::fs::read_link(&next).ok()?, &place)?;
                place = start;
                rest.extend(target);
            }
            Ok(_) => place = next,
            Err(error) if error.kind() == io::ErrorKind::NotFound => place = next,
            Err(_) => return None,
        }
    }
    Some(place)
}

/// Where to start for `path`, and the names from there on, the last one first.
fn steps(path: &Path, base: &Path) -> Option<(PathBuf, Vec<OsString>)> {
    let joined = local_path(path, base)?;
    let path = plain(path);
    let (start, path) = match path.components().next() {
        // `C:a` depends on the folder that a program runs in.
        Some(Component::Prefix(_)) if !path.has_root() => return None,
        Some(Component::Prefix(_) | Component::RootDir) => (PathBuf::new(), &*joined),
        _ => (plain(base).into_owned(), &*path),
    };
    let mut start = start;
    let mut names = Vec::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => start.push(component),
            Component::CurDir => {}
            Component::ParentDir | Component::Normal(_) => {
                names.push(component.as_os_str().to_owned());
            }
        }
    }
    names.reverse();
    Some((start, names))
}

/// The real place of a folder that the user or a walk has gone to.
pub(crate) fn real_place(folder: &Path) -> PathBuf {
    let place = folder
        .canonicalize()
        .or_else(|_| std::path::absolute(folder));
    // On some disks, Windows can't tell the real place.
    place.map_or_else(|_| folder.to_owned(), |place| plain(&place).into_owned())
}

/// `\\?\C:\x` as `C:\x`, and `\\?\UNC\server\share` as `\\server\share`. Windows writes
/// the real place of a file like the first, and takes other slashes there, too. Both
/// ways to write a place count as the same.
pub(crate) fn plain(path: &Path) -> Cow<'_, Path> {
    let is_slash = |byte: &u8| matches!(byte, b'/' | b'\\');
    let rest = path.to_str().and_then(|text| match text.as_bytes() {
        [a, b, b'?', c, ..] if [a, b, c].into_iter().all(is_slash) => Some(&text[4..]),
        _ => None,
    });
    match rest.map(str::as_bytes) {
        Some([drive, b':', slash, ..]) if drive.is_ascii_alphabetic() && is_slash(slash) => {
            Path::new(rest.unwrap_or_default()).into()
        }
        Some([b'u' | b'U', b'n' | b'N', b'c' | b'C', slash, ..]) if is_slash(slash) => {
            PathBuf::from(format!(r"\\{}", &rest.unwrap_or_default()[4..])).into()
        }
        _ => path.into(),
    }
}

/// The share or device that a Windows path starts with.
fn other_than_drive(path: &Path) -> Option<Prefix<'_>> {
    match path.components().next() {
        Some(Component::Prefix(prefix)) => {
            Some(prefix.kind()).filter(|kind| !matches!(kind, Prefix::Disk(_)))
        }
        _ => None,
    }
}

/// Server and share of a [`plain`] Windows path.
fn share(path: &Path) -> Option<(String, String)> {
    match other_than_drive(path)? {
        // `//?/x` has no server, only another way to write a path.
        Prefix::UNC(server, _) if server == "?" => None,
        Prefix::UNC(server, share) => Some((
            server.to_string_lossy().to_lowercase(),
            share.to_string_lossy().to_lowercase(),
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drives_and_shares_can_be_written_in_two_ways() {
        for drive in [r"\\?\C:\a", "//?/C:/a", r"\/?\c:/a"] {
            assert_eq!(plain(Path::new(drive)), Path::new(&drive[4..]));
        }
        for share in [r"\\?\UNC\host.example\share", "//?/unc/host.example\\share"] {
            let same = Path::new(r"\\host.example\share");
            assert_eq!(plain(Path::new(share)), same, "{share}");
            assert_eq!(local_path(Path::new(share), Path::new("work")), None);
        }
        for other in [
            r"\\?\C:",
            r"\\?\C:a",
            r"\\?\UNCLE\a",
            r"\\?\Volume{1}\a",
            r"\\.\C:\a",
            r"\??\C:\a",
            "//C:/a",
        ] {
            assert_eq!(plain(Path::new(other)), Path::new(other));
            assert_eq!(local_path(Path::new(other), Path::new("work")), None);
        }
    }

    /// `//tmp/x` is the same place as `/tmp/x` here, written like a share.
    #[cfg(unix)]
    #[test]
    fn links_are_followed_only_to_local_places() {
        use std::os::unix::fs::symlink;

        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().canonicalize().unwrap();
        let place = |path: &str| local_place(Path::new(path), &folder);
        std::fs::create_dir_all(folder.join("real/inner")).unwrap();
        symlink("real", folder.join("link")).unwrap();
        symlink(folder.join("link/inner"), folder.join("two")).unwrap();
        symlink(format!("/{}/real", folder.display()), folder.join("share")).unwrap();
        symlink("share/inner", folder.join("behind")).unwrap();
        symlink("around", folder.join("around")).unwrap();

        for (path, real) in [
            ("real/inner", "real/inner"),
            ("link/inner/new", "real/inner/new"),
            ("two", "real/inner"),
            ("real/../link", "real"),
            ("missing/../real", "real"),
        ] {
            assert_eq!(place(path), Some(folder.join(real)), "{path}");
            let whole = folder.join(path);
            assert_eq!(place(whole.to_str().unwrap()), Some(folder.join(real)));
        }
        for other in [
            "share",
            "share/inner",
            "behind",
            "around",
            "link/../real",
            "real\0",
        ] {
            assert_eq!(place(other), None, "{other}");
        }
        assert_eq!(place(&format!("/{}", folder.display())), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_drive_without_a_slash_names_no_place() {
        let folder = tempfile::tempdir().unwrap();
        let folder = real_place(folder.path());
        for (path, is_place) in [
            ("C:a", false),
            (r"C:..\a", false),
            ("a", true),
            (r"\a", true),
        ] {
            let place = local_place(Path::new(path), &folder);
            assert_eq!(place.is_some(), is_place, "{path}: {place:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_project_on_a_drive_reaches_only_drives() {
        for base in [r"C:\work", r"\\?\C:\work", "//?/C:/work"] {
            let reached = |path: &str| local_path(Path::new(path), Path::new(base));
            for own in [
                r"C:\work\a",
                r"\\?\C:\work\a",
                "//?/C:/work/a",
                "a",
                r"\work\a",
            ] {
                assert_eq!(
                    reached(own).unwrap(),
                    Path::new(r"C:\work\a"),
                    "{own} from {base}"
                );
            }
            assert_eq!(reached(r"\\?\D:\a").unwrap(), Path::new(r"D:\a"));
            // `..` ends at the drive.
            let up = reached("//?/C:/../UNC/host.example/share/a").unwrap();
            assert_eq!(
                std::path::absolute(up).unwrap(),
                Path::new(r"C:\UNC\host.example\share\a")
            );
            for other in [
                "//host.example",
                "//host.example/share/a",
                r"\\?\UNC\host.example\share\a",
                "//?/UNC/host.example/share/a",
                r"\\?\Volume{1}\a",
                r"\\.\C:\a",
                r"\\.\UNC\host.example\share\a",
                r"\??\C:\a",
            ] {
                assert_eq!(reached(other), None, "{other} from {base}");
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_project_on_a_share_reaches_only_that_share() {
        for base in [
            r"\\host.example\share\work",
            r"\\?\UNC\host.example\share\work",
            "//?/UNC/host.example/share/work",
        ] {
            let reaches = |path: &str| local_path(Path::new(path), Path::new(base)).is_some();
            for own in [
                "a",
                r"..\a",
                "//HOST.example/Share/a",
                r"\\host.example\share\a",
                r"\\?\UNC\host.example\share\a",
                "//?/UNC/host.example/share/a",
                "C:/a",
                r"\\?\C:\a",
            ] {
                assert!(reaches(own), "{own} from {base}");
            }
            for other in [
                "//other.example/share/a",
                r"\\host.example\other\a",
                r"\\?\UNC\other.example\share\a",
                r"\\.\pipe\a",
                "//host.example",
                "//other.example",
                "//other.example//share/a",
                r"\\other.example\",
                "//?/UNC/other.example/share/a",
                "//?/pipe/a",
            ] {
                assert!(!reaches(other), "{other} from {base}");
            }
        }
    }
}
