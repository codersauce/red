//! Walks through the files of a project, with the lists of files to leave out that are local.

use std::{
    io::{BufRead as _, BufReader},
    path::{Path, PathBuf},
};

use ignore::{DirEntry, Error, WalkBuilder};
use red_workspace_search::{walk, Checkouts, Lists, WorkspaceSearch};

use crate::{
    local_paths::{local_place, real_place},
    utils::{git_marker, git_stays_local, is_local_checkout, Marker},
};

/// The files in a folder with names that a walk leaves out.
pub(crate) const LISTS: [&str; 3] = [".gitignore", ".ignore", ".rgignore"];

/// Everything below `root` that `keep` lets through. A folder is one entry, without its
/// files, if its repository or a list in it is not local.
pub(crate) fn walk(
    mut builder: WalkBuilder,
    root: &Path,
    filtered: bool,
    keep: impl Fn(&DirEntry) -> bool + Send + Sync + 'static,
) -> impl Iterator<Item = Result<DirEntry, Error>> {
    let lists = use_lists(&mut builder, root, filtered);
    let enters = move |folder: &DirEntry| enters_folder(folder.path(), lists);
    walk::walk(builder, enters, keep)
}

/// What is directly in a folder.
pub(crate) fn list(
    mut builder: WalkBuilder,
    folder: &Path,
    filtered: bool,
    keep: impl Fn(&DirEntry) -> bool + Send + Sync + 'static,
) -> impl Iterator<Item = Result<DirEntry, Error>> {
    use_lists(&mut builder, folder, filtered);
    walk::walk(builder, |_| false, keep)
}

/// Lets a `filtered` walk use the lists of `folder` that are local.
pub(crate) fn use_lists(builder: &mut WalkBuilder, folder: &Path, filtered: bool) -> Lists {
    let lists = if filtered {
        lists_around(folder)
    } else {
        Lists::default()
    };
    lists.apply(builder);
    lists
}

/// Whether a walk that uses these lists goes on with this entry.
pub(crate) fn enters(entry: &DirEntry, lists: Lists) -> bool {
    !walk::is_folder(entry) || enters_folder(entry.path(), lists)
}

fn enters_folder(folder: &Path, lists: Lists) -> bool {
    (!lists.files || files_stay_local(folder))
        && (!lists.excludes || is_local_checkout(folder) && excludes_stay_local(folder))
}

/// The lists that count in `folder`. A walk reads those around its real place, too, and
/// can't leave out a single one.
fn lists_around(folder: &Path) -> Lists {
    let place = real_place(folder);
    let files = files_stay_local(folder) && place.ancestors().all(files_stay_local);
    Lists {
        files,
        excludes: git_stays_local(folder) && place.ancestors().all(excludes_stay_local),
    }
}

/// Whether a walk that reads the lists in `folder` reads only local files.
fn files_stay_local(folder: &Path) -> bool {
    LISTS.iter().all(|name| {
        folder.join(name).symlink_metadata().is_err() || local_list(folder, name).is_some()
    })
}

/// Where a list in `folder` is, if that is a local place and reading it can't wait forever.
pub(crate) fn local_list(folder: &Path, name: &str) -> Option<PathBuf> {
    let list = folder.join(name);
    let place = if list.symlink_metadata().ok()?.is_symlink() {
        local_place(Path::new(name), &real_place(folder))?
    } else {
        list
    };
    let kind = place.metadata().map(|metadata| metadata.file_type());
    // Without a file, there is nothing to read.
    kind.map_or(true, |kind| kind.is_file() || kind.is_dir())
        .then_some(place)
}

/// Whether a walk finds the exclude list of a checkout in a local place.
///
/// It takes a path in a `.git` file, and some in a `commondir`, as seen from the working
/// directory. Git takes them as seen from the file, so the check for Git isn't enough.
fn excludes_stay_local(checkout: &Path) -> bool {
    // It also looks for this one.
    if checkout
        .join(".jj")
        .symlink_metadata()
        .is_ok_and(|it| it.is_symlink())
        && local_place(Path::new(".jj"), &real_place(checkout)).is_none()
    {
        return false;
    }
    let first_line = |file: PathBuf| {
        let file = std::fs::File::open(file).ok()?;
        BufReader::new(file).lines().next()?.ok()
    };
    let Marker::Local(marker) = git_marker(checkout) else {
        return true;
    };
    if !marker.is_file() {
        return true;
    }
    let Some(pointer) = first_line(marker) else {
        return true;
    };
    let Some(target) = pointer.strip_prefix("gitdir: ") else {
        return true;
    };
    let from = real_place(Path::new("."));
    let Some(directory) = local_place(Path::new(target), &from) else {
        return false;
    };
    let Some(common) = local_place(Path::new("commondir"), &directory) else {
        return false;
    };
    let Some(target) = Some(common)
        .filter(|file| file.is_file())
        .and_then(first_line)
    else {
        return true;
    };
    let base = if target.starts_with('.') {
        &directory
    } else {
        &from
    };
    local_place(Path::new(&target), base).is_some()
}

/// The search for text in files.
pub(crate) fn content_search() -> WorkspaceSearch {
    WorkspaceSearch::new(Checkouts {
        around: lists_around,
        enters: enters_folder,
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

    /// The files with `text` in them.
    fn searched(root: &Path) -> Vec<String> {
        let query = Query {
            pattern: "text".into(),
            regex: false,
            visibility: Visibility::default(),
        };
        let found = content_search().search(root, &query, &AtomicBool::new(false));
        let found = found.unwrap().matches.into_iter();
        let mut found: Vec<_> = found
            .map(|it| it.path.strip_prefix(root).unwrap_or(&it.path).to_owned())
            .map(|path| path.to_str().unwrap().to_string())
            .collect();
        found.sort_unstable();
        found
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

    /// The walk takes some paths as seen from the working directory, and Git doesn't.
    #[test]
    fn a_list_that_is_found_from_the_working_directory_is_local_too() {
        let place = tempfile::tempdir().unwrap();
        let place = place.path().canonicalize().unwrap();
        // Deep enough that the way up from there doesn't end at the top.
        let root = place.join("root");
        let one = root.join("a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/one");
        let git = place.join("git");
        write(git.join("info/exclude"), "listed\n");
        write(one.join("listed"), "");
        write(one.join("kept"), "");
        let here = std::env::current_dir().unwrap().canonicalize().unwrap();
        let up = "../".repeat(here.components().count() - 1);
        let from_here = |path: &Path| format!("{up}{}", path.strip_prefix("/").unwrap().display());

        let absolute = git.display().to_string();
        for (pointer, common, is_local) in [
            (from_here(&git), absolute.clone(), true),
            (from_here(&git), format!("/{absolute}"), false),
        ] {
            write(git.join("commondir"), &format!("{common}\n"));
            write(one.join(".git"), &format!("gitdir: {pointer}\n"));
            assert!(git_stays_local(&one));
            let name = one.strip_prefix(&root).unwrap().join("kept");
            let walked = walked(&root);
            let entered = walked.iter().any(|path| Path::new(path) == name);
            assert_eq!(entered, is_local, "{common}: {walked:?}");
            // As the project itself, it shows its files.
            let inside: &[_] = if is_local {
                &["kept"]
            } else {
                &["kept", "listed"]
            };
            assert_eq!(self::walked(&one), inside, "{common}");
            let listed = list(WalkBuilder::new(&one), &one, true, |_| true);
            assert_eq!(names(&one, listed), inside, "{common}");
        }
    }

    #[test]
    fn a_folder_behind_a_link_has_the_lists_of_its_own_checkout() {
        let place = tempfile::tempdir().unwrap();
        let place = place.path().canonicalize().unwrap();
        let (checkout, git) = (place.join("checkout"), place.join("git"));
        write(git.join("info/exclude"), "listed\n");
        write(checkout.join("src/listed"), "");
        write(checkout.join("src/kept"), "");
        let link = place.join("link");
        std::os::unix::fs::symlink(checkout.join("src"), &link).unwrap();
        write(git.join("commondir"), &format!("{}\n", git.display()));
        for (slash, inside) in [("", &["kept"][..]), ("/", &["kept", "listed"])] {
            let pointer = format!("gitdir: {slash}{}\n", git.display());
            write(checkout.join(".git"), &pointer);
            assert_eq!(walked(&link), inside);
        }
        // Also if the `.git` itself is a link.
        fs::remove_file(checkout.join(".git")).unwrap();
        for (slash, inside) in [("", &["kept"][..]), ("/", &["kept", "listed"])] {
            let target = format!("{slash}{}", git.display());
            std::os::unix::fs::symlink(target, checkout.join(".git")).unwrap();
            assert_eq!(walked(&link), inside);
            fs::remove_file(checkout.join(".git")).unwrap();
        }
    }

    /// `//tmp/x` is the same place as `/tmp/x` here, written like a share.
    #[test]
    fn a_list_behind_a_link_counts_only_in_a_local_place() {
        let place = tempfile::tempdir().unwrap();
        let place = place.path().canonicalize().unwrap();
        let lists = place.join("lists");
        write(lists.join("list"), "listed\n");
        // In the folder of the walk, around it, and below it.
        for (at, name) in [
            ("around/project", ".gitignore"),
            ("around/project", ".ignore"),
            ("around/project", ".rgignore"),
            ("around", ".ignore"),
            ("around/project/inner", ".gitignore"),
            ("around/project/inner", ".ignore"),
            ("around/project/inner", ".rgignore"),
        ] {
            let project = place.join("around/project");
            fs::create_dir_all(project.join(".git")).unwrap();
            for file in ["listed", "kept", "inner/listed", "inner/kept"] {
                write(project.join(file), "text\n");
            }
            let list_file = place.join(at).join(name);
            for slash in ["", "/"] {
                let target = format!("{slash}{}/list", lists.display());
                std::os::unix::fs::symlink(target, &list_file).unwrap();
                let is_inner = at.ends_with("inner");
                let expected: &[&str] = match (slash, is_inner) {
                    ("", false) => &["inner", "inner/kept", "kept"],
                    ("", true) => &["inner", "inner/kept", "kept", "listed"],
                    (_, false) => &["inner", "inner/kept", "inner/listed", "kept", "listed"],
                    // The folder without its files.
                    (_, true) => &["inner", "kept", "listed"],
                };
                // Only the search for text knows this one.
                if name != ".rgignore" {
                    let mut walked = walked(&project);
                    walked.retain(|it| !it.starts_with('.') && !it.contains("/."));
                    assert_eq!(walked, expected, "{at}/{name} {slash:?}");
                }
                let mut files = expected.to_vec();
                files.retain(|it| *it != "inner");
                assert_eq!(searched(&project), files, "{at}/{name} {slash:?}");
                if at == "around/project" && name != ".rgignore" {
                    let listed = list(WalkBuilder::new(&project), &project, true, |_| true);
                    let is_shown = names(&project, listed).contains(&"listed".to_string());
                    assert_eq!(is_shown, slash == "/", "{name} {slash:?}");
                }
                fs::remove_file(&list_file).unwrap();
            }
        }
    }

    /// The walk also reads a list that doesn't count, above a repository. The pipe shows that
    /// it reads none that could wait forever, and none that isn't local.
    #[test]
    fn a_walk_does_not_wait_for_a_list() {
        let place = tempfile::tempdir().unwrap();
        let place = place.path().canonicalize().unwrap();
        let project = place.join("around/project");
        fs::create_dir_all(project.join(".git")).unwrap();
        write(project.join("kept"), "text\n");
        write(project.join("inner/listed"), "text\n");
        let pipe = place.join("pipe");
        nix::unistd::mkfifo(&pipe, nix::sys::stat::Mode::S_IRWXU).unwrap();
        let (sender, done) = mpsc::channel();
        thread::spawn(move || {
            for at in ["around", "around/project", "around/project/inner"] {
                for name in LISTS {
                    let list_file = place.join(at).join(name);
                    for slash in ["", "/"] {
                        let target = format!("{slash}{}", pipe.display());
                        std::os::unix::fs::symlink(target, &list_file).unwrap();
                        let found = searched(&project);
                        let is_shown = found.contains(&"inner/listed".to_string());
                        assert_eq!(is_shown, !at.ends_with("inner"), "{at}/{name}");
                        assert!(found.contains(&"kept".to_string()));
                        if name != ".rgignore" {
                            assert!(walked(&project).contains(&"kept".to_string()));
                        }
                        fs::remove_file(&list_file).unwrap();
                    }
                }
            }
            sender.send(()).unwrap();
        });
        done.recv_timeout(Duration::from_secs(60))
            .expect("nothing waits for the pipe");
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
