//! Which folders the trust that Claude Code has recorded covers.

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde_json::Value;

use crate::{
    local_paths::{local_path, plain},
    utils::{git_common_directory, git_directory},
};

/// Whether `projects`, as Claude Code has recorded them, let it work in the real path `cwd`.
/// Trust ends at a repository, except that a worktree has the trust of its main checkout.
pub(super) fn covers(projects: &Value, cwd: &Path) -> bool {
    let trusted = |folder: &Path| projects[key(folder)]["hasTrustDialogAccepted"] == true;
    for folder in cwd.ancestors() {
        if trusted(folder) {
            return true;
        }
        if folder.join(".git").exists() {
            return main_checkout(folder).is_some_and(|main| trusted(&main));
        }
    }
    false
}

/// How Claude Code writes a folder. On Windows that is `C:/project`, not `\\?\C:\project`.
fn key(folder: &Path) -> String {
    if cfg!(windows) {
        plain(folder).to_string_lossy().replace('\\', "/")
    } else {
        folder.to_string_lossy().into_owned()
    }
}

/// The main checkout of a worktree, if its repository has a worktree in exactly this folder.
///
/// The `.git` file of `folder` alone proves nothing, because a project can come with one that
/// names any repository. Only the repository's own list counts. `folder` is a real path.
fn main_checkout(folder: &Path) -> Option<PathBuf> {
    let entry = git_directory(folder)?.canonicalize().ok()?;
    let repository = git_common_directory(&entry)?.canonicalize().ok()?;
    if repository.file_name()? != ".git" || entry.parent()? != repository.join("worktrees") {
        return None;
    }
    let listed = fs::read_to_string(entry.join("gitdir")).ok()?;
    let listed = local_path(Path::new(listed.trim_end_matches(['\r', '\n'])), &entry)?;
    // Compares the folders. As a link, `.git` could lead to the file of another worktree.
    if listed.parent()?.canonicalize().ok()? != folder {
        return None;
    }
    repository.parent().map(Path::to_owned)
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use serde_json::json;

    use super::*;

    /// A folder with the repository `main` and its worktree `worktree`.
    struct Folder {
        root: PathBuf,
        _guard: tempfile::TempDir,
    }

    impl Folder {
        fn new() -> Self {
            let guard = tempfile::tempdir().unwrap();
            let folder = Self {
                root: guard.path().canonicalize().unwrap(),
                _guard: guard,
            };
            folder.repository("main");
            folder.git("main", &["worktree", "add", "-q", "../worktree"]);
            folder
        }

        fn at(&self, path: &str) -> PathBuf {
            // Joins each part, because `\\?\` paths on Windows don't take a `/`.
            path.split('/')
                .fold(self.root.clone(), |at, part| at.join(part))
        }

        fn git(&self, folder: &str, args: &[&str]) {
            let output = Command::new("git")
                .args(["-c", "user.name=a", "-c", "user.email=a@example.invalid"])
                .args(["-c", "commit.gpgsign=false"])
                .args(["-c", "protocol.file.allow=always"])
                .args(args)
                .current_dir(plain(&self.at(folder)))
                .output()
                .unwrap();
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{args:?}: {error}");
        }

        fn repository(&self, name: &str) {
            fs::create_dir(self.at(name)).unwrap();
            self.git(name, &["init", "-q"]);
            self.git(name, &["commit", "-q", "--allow-empty", "-m", "a"]);
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.at(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        /// Whether `folder` may be used after the user trusted only `trusted`.
        fn covers(&self, trusted: &str, folder: &str) -> bool {
            let projects = json!({ key(&self.at(trusted)): { "hasTrustDialogAccepted": true } });
            covers(&projects, &self.at(folder).canonicalize().unwrap())
        }
    }

    #[test]
    fn a_worktree_has_the_trust_of_its_main_checkout() {
        let folder = Folder::new();
        fs::create_dir(folder.at("worktree/src")).unwrap();
        for inside in ["main", "worktree", "worktree/src"] {
            assert!(folder.covers("main", inside), "{inside}");
            assert!(!folder.covers("other", inside), "{inside}");
        }
        assert!(folder.covers("worktree", "worktree/src"));
        assert!(!folder.covers("worktree", "main"));
        assert!(!covers(&Value::Null, &folder.at("worktree")));

        // Git can also write both paths relative to where they are.
        folder.write("worktree/.git", "gitdir: ../main/.git/worktrees/worktree\n");
        folder.write(
            "main/.git/worktrees/worktree/gitdir",
            "../../../../worktree/.git\n",
        );
        assert!(folder.covers("main", "worktree"));
    }

    #[test]
    fn a_project_cannot_take_the_trust_of_a_repository_that_does_not_list_it() {
        let folder = Folder::new();
        let main = folder.at("main").to_string_lossy().into_owned();
        for project in ["project", "main/vendor/project"] {
            let up = if project == "project" {
                ".."
            } else {
                "../../.."
            };
            for target in [
                format!("{main}/.git/worktrees/worktree"),
                format!("{up}/main/.git/worktrees/worktree"),
                format!("{main}/.git/worktrees/project"),
                format!("{main}/.git/worktrees"),
                format!("{main}/.git"),
                main.clone(),
                // Its own list names the project, but the trusted repository's doesn't.
                "own/worktrees/project".into(),
            ] {
                folder.write(&format!("{project}/.git"), &format!("gitdir: {target}\n"));
                let own = format!("{project}/own/worktrees/project");
                let back = folder.at(project).join(".git");
                folder.write(&format!("{own}/gitdir"), &back.to_string_lossy());
                folder.write(&format!("{own}/commondir"), &format!("{main}/.git"));
                assert!(!folder.covers("main", project), "{project}: {target}");
            }
            assert!(folder.covers(project, project));
        }
        assert!(folder.covers("main", "worktree"));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_does_not_make_a_project_a_worktree() {
        let folder = Folder::new();
        fs::create_dir(folder.at("project")).unwrap();
        for target in ["worktree/.git", "main/.git", "main/.git/worktrees/worktree"] {
            let link = folder.at("project/.git");
            std::os::unix::fs::symlink(folder.at(target), &link).unwrap();
            assert!(!folder.covers("main", "project"), "{target}");
            fs::remove_file(link).unwrap();
        }

        // A link to the worktree leads to the worktree itself, from both sides.
        std::os::unix::fs::symlink(folder.at("worktree"), folder.at("link")).unwrap();
        assert!(folder.covers("main", "link"));
        let through_link = folder.at("link/.git").to_string_lossy().into_owned();
        folder.write("main/.git/worktrees/worktree/gitdir", &through_link);
        assert!(folder.covers("main", "worktree"));
    }

    #[test]
    fn a_moved_or_removed_worktree_is_no_longer_covered() {
        let folder = Folder::new();
        fs::rename(folder.at("worktree"), folder.at("moved")).unwrap();
        assert!(!folder.covers("main", "moved"));
        folder.git("moved", &["worktree", "repair"]);
        assert!(folder.covers("main", "moved"));

        fs::remove_dir_all(folder.at("main/.git/worktrees/worktree")).unwrap();
        assert!(!folder.covers("main", "moved"));
    }

    #[test]
    fn a_submodule_needs_its_own_trust() {
        let folder = Folder::new();
        folder.repository("source");
        // This name puts its repository into a folder `worktrees`, too.
        for name in ["submodule", "worktrees/submodule"] {
            folder.git(
                "main",
                &["submodule", "add", "-q", "--name", name, "../source", name],
            );
            let checkout = format!("main/{name}");
            assert!(!folder.covers("main", &checkout), "{name}");
            assert!(folder.covers(&checkout, &checkout), "{name}");
        }
        folder.git("main/submodule", &["worktree", "add", "-q", "../../second"]);
        for trusted in ["main", "main/submodule"] {
            assert!(!folder.covers(trusted, "second"), "{trusted}");
        }
    }

    #[test]
    fn a_worktree_of_a_bare_repository_needs_its_own_trust() {
        let folder = Folder::new();
        folder.git("main", &["clone", "-q", "--bare", ".", "../all/bare"]);
        folder.git("all/bare", &["worktree", "add", "-q", "../../second"]);
        for trusted in ["all/bare", "all", "main"] {
            assert!(!folder.covers(trusted, "second"), "{trusted}");
        }
        assert!(folder.covers("second", "second"));
    }

    #[cfg(windows)]
    #[test]
    fn folders_on_windows_are_written_with_slashes() {
        for (folder, written) in [
            (r"\\?\C:\Users\a b\project", "C:/Users/a b/project"),
            (r"C:\project", "C:/project"),
            (r"\\?\UNC\host.example\share\a", "//host.example/share/a"),
        ] {
            assert_eq!(key(Path::new(folder)), written);
        }
    }
}
