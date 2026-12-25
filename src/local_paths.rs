//! Which paths Red reads by itself: those on this computer, and on the network share
//! that the project is on. The user can open files anywhere.

use std::{
    borrow::Cow,
    path::{Component, Path, PathBuf, Prefix},
};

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
