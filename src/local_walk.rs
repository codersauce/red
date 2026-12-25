//! Walks through the files of a project, with the exclude lists of its local checkouts.

use std::path::Path;

use ignore::{DirEntry, Error, WalkBuilder};
use red_workspace_search::{walk, Checkouts, WorkspaceSearch};

use crate::utils::{git_stays_local, is_local_checkout};

/// Everything below `root` that `keep` lets through. A checkout whose repository is not
/// local is one entry, without its files.
pub(crate) fn walk(
    mut builder: WalkBuilder,
    root: &Path,
    excludes: bool,
    keep: impl Fn(&DirEntry) -> bool + Send + Sync + 'static,
) -> impl Iterator<Item = Result<DirEntry, Error>> {
    let excludes = excludes && git_stays_local(root);
    builder.git_exclude(excludes);
    let enters = move |folder: &DirEntry| !excludes || is_local_checkout(folder.path());
    walk::walk(builder, enters, keep)
}

/// What is directly in a folder.
pub(crate) fn list(
    mut builder: WalkBuilder,
    folder: &Path,
    excludes: bool,
    keep: impl Fn(&DirEntry) -> bool + Send + Sync + 'static,
) -> impl Iterator<Item = Result<DirEntry, Error>> {
    builder.git_exclude(excludes && git_stays_local(folder));
    walk::walk(builder, |_| false, keep)
}

/// Whether a walk that uses exclude lists goes on with this entry.
pub(crate) fn enters(entry: &DirEntry) -> bool {
    !walk::is_folder(entry) || is_local_checkout(entry.path())
}

/// The search for text in files.
pub(crate) fn content_search() -> WorkspaceSearch {
    WorkspaceSearch::new(Checkouts {
        around: git_stays_local,
        enters: is_local_checkout,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use std::{
        collections::BTreeSet,
        fs,
        path::PathBuf,
        process::Command,
        sync::{atomic::AtomicBool, mpsc},
        thread,
        time::Duration,
    };

    use red_workspace_search::{Query, Visibility};

    use super::*;

    fn write(path: PathBuf, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn names(root: &Path, entries: impl Iterator<Item = Result<DirEntry, Error>>) -> Vec<String> {
        let entries = entries.map(|entry| entry.unwrap().into_path());
        let names: BTreeSet<_> = entries
            .filter_map(|path| Some(path.strip_prefix(root).ok()?.to_str()?.to_string()))
            .filter(|name| !name.is_empty())
            .collect();
        names.into_iter().collect()
    }

    fn walked(root: &Path) -> Vec<String> {
        let mut builder = WalkBuilder::new(root);
        builder.hidden(false).git_global(false);
        let not_git = |entry: &DirEntry| entry.file_name() != ".git";
        names(root, walk(builder, root, true, not_git))
    }

    /// A project with an ordinary checkout, a worktree and a submodule in it. Each has a
    /// file `kept`, and a file `excluded` that is on its list.
    fn project() -> tempfile::TempDir {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let git = |folder: &Path, args: &[&str]| {
            let mut git = Command::new("git");
            git.args(["-c", "user.name=a", "-c", "user.email=a@example.invalid"])
                .args([
                    "-c",
                    "protocol.file.allow=always",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .arg("-C")
                .arg(folder)
                .args(args);
            assert!(git.output().unwrap().status.success(), "{args:?}");
        };
        for folder in ["source", "root", "root/checkout"] {
            fs::create_dir(root.join(folder)).unwrap();
            git(&root.join(folder), &["init", "-q"]);
            git(
                &root.join(folder),
                &["commit", "-q", "--allow-empty", "-m", "a"],
            );
        }
        let top = root.join("root");
        git(&top, &["worktree", "add", "-q", "worktree"]);
        git(&top, &["submodule", "add", "-q", "../source", "submodule"]);
        for list in [".git", "checkout/.git", ".git/modules/submodule"] {
            write(top.join(list).join("info/exclude"), "excluded\n");
        }
        for folder in ["", "checkout", "worktree", "submodule"] {
            write(top.join(folder).join("kept"), "");
            write(top.join(folder).join("excluded"), "");
        }
        project
    }

    #[test]
    fn checkouts_in_a_project_show_as_in_any_walk() {
        let project = project();
        let root = project.path().join("root");
        let mut builder = WalkBuilder::new(&root);
        builder.hidden(false).git_global(false);
        builder.filter_entry(|entry| entry.file_name() != ".git");
        let usual = names(&root, builder.build());
        assert_eq!(walked(&root), usual);
        for name in ["kept", "checkout/kept", "worktree/kept", "submodule/kept"] {
            assert!(usual.iter().any(|usual| usual == name), "{name}: {usual:?}");
        }
        for name in ["excluded", "checkout/excluded", "worktree/excluded"] {
            assert!(
                !usual.iter().any(|usual| usual == name),
                "{name}: {usual:?}"
            );
        }
        assert_eq!(walked(&root.join("worktree")), ["kept"]);
    }

    /// `//tmp/x` is the same place as `/tmp/x` here, written like a share. A list that
    /// hides nothing was not read.
    #[test]
    fn a_checkout_with_another_repository_is_one_entry() {
        for folder in ["one", "a/b/c/one"] {
            let place = tempfile::tempdir().unwrap();
            let (root, git) = (place.path().join("root"), place.path().join("git"));
            let one = root.join(folder);
            write(git.join("info/exclude"), "listed\n");
            write(one.join("listed"), "");
            write(one.join("kept"), "");
            for (pointer, common, entered) in [("", "", true), ("/", "", false), ("", "/", false)] {
                write(
                    git.join("commondir"),
                    &format!("{common}{}\n", git.display()),
                );
                let pointer = format!("gitdir: {pointer}{}\n", git.display());
                write(one.join(".git"), &pointer);
                let own = |name: &str| format!("{folder}/{name}");
                let walked = walked(&root);
                assert!(walked.contains(&folder.to_string()), "{walked:?}");
                assert_eq!(walked.contains(&own("kept")), entered, "{walked:?}");
                assert!(!walked.contains(&own("listed")), "{walked:?}");

                // As the project itself, it shows its files.
                let mut inside = vec!["kept", "listed"];
                inside.truncate(if entered { 1 } else { 2 });
                assert_eq!(self::walked(&one), inside);
            }
        }
    }

    /// A pipe without a writer holds up everyone who reads it.
    #[test]
    fn the_repository_of_a_folder_that_is_only_listed_is_not_read() {
        let place = tempfile::tempdir().unwrap();
        let (root, git) = (place.path().join("root"), place.path().join("git"));
        let pipe = git.join("commondir");
        write(root.join("one/kept"), "");
        write(
            root.join("two/.git"),
            &format!("gitdir: /{}\n", git.display()),
        );
        fs::create_dir(&git).unwrap();
        nix::unistd::mkfifo(&pipe, nix::sys::stat::Mode::S_IRWXU).unwrap();

        let (sender, done) = mpsc::channel();
        let folder = root.clone();
        thread::spawn(move || {
            let listed = names(
                &folder,
                list(WalkBuilder::new(&folder), &folder, true, |_| true),
            );
            sender.send((listed, walked(&folder))).unwrap();
        });
        let (listed, walked) = done
            .recv_timeout(Duration::from_secs(60))
            .expect("the walk read the other repository");
        assert_eq!(listed, ["one", "two"]);
        assert_eq!(walked, ["one", "one/kept", "two"]);
    }

    /// The first search reads the files. A later one also has an index of them.
    #[test]
    fn a_search_for_text_shows_the_same_checkouts() {
        let place = tempfile::tempdir().unwrap();
        let (root, git) = (place.path().join("root"), place.path().join("git"));
        write(root.join("one/kept"), "text");
        write(root.join("two/kept"), "text");
        let pointer = format!("gitdir: /{}\n", git.display());
        write(root.join("two/.git"), &pointer);
        fs::create_dir(&git).unwrap();
        nix::unistd::mkfifo(&git.join("commondir"), nix::sys::stat::Mode::S_IRWXU).unwrap();

        let (sender, done) = mpsc::channel();
        thread::spawn(move || {
            for (folder, found) in [(root.clone(), "one/kept"), (root.join("two"), "kept")] {
                let mut search = content_search();
                let query = Query {
                    pattern: "text".into(),
                    regex: false,
                    visibility: Visibility::default(),
                };
                loop {
                    let result = search.search(&folder, &query, &AtomicBool::new(false));
                    let result = result.unwrap();
                    let paths: Vec<_> = result.matches.iter().map(|one| &one.path).collect();
                    assert_eq!(paths, [Path::new(found)]);
                    if result.index_ready {
                        break;
                    }
                    thread::sleep(Duration::from_millis(5));
                }
            }
            sender.send(()).unwrap();
        });
        done.recv_timeout(Duration::from_secs(60))
            .expect("the search ends");
    }

    #[test]
    fn a_folder_can_be_opened_through_a_link() {
        let place = tempfile::tempdir().unwrap();
        write(place.path().join("real/folder/file"), "");
        let link = place.path().join("link");
        std::os::unix::fs::symlink(place.path().join("real"), &link).unwrap();
        assert_eq!(walked(&link), ["folder", "folder/file"]);
        let listed = list(WalkBuilder::new(&link), &link, true, |_| true);
        assert_eq!(names(&link, listed), ["folder"]);
    }
}
