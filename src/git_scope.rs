//! Which folders of a project Git leaves out when Red asks for its changes: those with
//! a repository in another place than [`crate::local_paths`] names.

use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{Arc, LazyLock, Mutex},
    thread,
    time::{Duration, Instant, SystemTime},
};

use crate::utils::{git_checkout_root, git_common_directory, git_directory, is_local_checkout};

/// Only Windows takes a path like `//server/share` to another computer. The tests run
/// everywhere.
const APPLIES: bool = cfg!(windows) || cfg!(test);
/// Names that fit on a command line, on Windows too.
const MAX_NAMES: usize = 16 * 1024;
/// For what the times of files don't tell, such as other settings.
const MAX_AGE: Duration = Duration::from_secs(60);
const MAX_PROJECTS: usize = 16;

#[derive(Clone, Debug, PartialEq)]
struct Folder {
    /// From the top of the project.
    path: PathBuf,
    ignored: bool,
}

/// Whether [`limit`] can change these arguments of Git.
pub(crate) fn concerns(args: &[OsString]) -> bool {
    APPLIES && subcommand(args).is_some()
}

/// The arguments for Git in `directory`, so that it stays in the project's own checkouts.
/// They change only in a project with other ones.
pub(crate) fn limit(directory: &Path, args: Vec<OsString>) -> anyhow::Result<Vec<OsString>> {
    let Some(subcommand) = subcommand(&args).filter(|_| APPLIES) else {
        return Ok(args);
    };
    let limited = known_folders(directory)
        .map_err(|error| {
            anyhow::anyhow!("Red can't tell which folders Git has to leave out: {error}")
        })
        .and_then(|folders| limit_to(&folders, subcommand, args));
    if let Err(error) = &limited {
        crate::log_warn!("Git doesn't run in {}: {error}", directory.display());
    }
    limited
}

/// [`limit`] without holding up the caller's thread.
pub(crate) async fn limited(directory: &Path, args: &[&str]) -> anyhow::Result<Vec<OsString>> {
    let args: Vec<_> = args.iter().map(OsString::from).collect();
    if !concerns(&args) {
        return Ok(args);
    }
    let directory = directory.to_owned();
    tokio::task::spawn_blocking(move || limit(&directory, args)).await?
}

#[derive(Clone, Copy, PartialEq)]
enum Subcommand {
    Status,
    Diff,
    StashUntracked,
    /// Shows a status when it is done.
    StashBack,
    /// Writes a status into the message that an editor gets.
    Commit,
}

/// The subcommand of Git, and what comes after it.
fn arguments(args: &[OsString]) -> (Option<&OsString>, &[OsString]) {
    let mut rest = args;
    while let [option, _, after @ ..] = rest {
        if option != "-c" {
            break;
        }
        rest = after;
    }
    rest.split_first()
        .map_or((None, rest), |(name, options)| (Some(name), options))
}

fn subcommand(args: &[OsString]) -> Option<Subcommand> {
    let (name, options) = arguments(args);
    let has = |names: &[&str]| {
        let mut options = options.iter().take_while(|option| *option != "--");
        options.any(|option| names.iter().any(|name| option == name))
    };
    match name?.to_str()? {
        "status" => Some(Subcommand::Status),
        "diff" if !has(&["--cached", "--staged", "--no-index"]) => Some(Subcommand::Diff),
        "stash" if has(&["-u", "--include-untracked", "-a", "--all"]) => {
            Some(Subcommand::StashUntracked)
        }
        "stash" if has(&["pop", "apply"]) => Some(Subcommand::StashBack),
        "commit" | "merge" | "rebase" | "cherry-pick" | "revert" | "pull" => {
            Some(Subcommand::Commit)
        }
        _ => None,
    }
}

fn limit_to(
    folders: &[Folder],
    subcommand: Subcommand,
    mut args: Vec<OsString>,
) -> anyhow::Result<Vec<OsString>> {
    if folders.is_empty() {
        return Ok(args);
    }
    match subcommand {
        Subcommand::Commit => {
            args.splice(0..0, ["-c", "commit.status=false"].map(OsString::from));
            return Ok(args);
        }
        Subcommand::StashBack => {
            let action = args.iter().position(|arg| arg == "pop" || arg == "apply");
            args.insert(
                action.map_or(args.len(), |action| action + 1),
                "--quiet".into(),
            );
            return Ok(args);
        }
        // Git saves the stash, and then stops at the name of an ignored folder, or if
        // the call names files itself.
        Subcommand::StashUntracked => anyhow::ensure!(
            stashes_everything(&args) && folders.iter().all(|folder| !folder.ignored),
            "Git can't stash these untracked files, because a folder of this project \
             has its repository in another place"
        ),
        Subcommand::Status | Subcommand::Diff => {}
    }
    let length = |folder: &Folder| folder.path.as_os_str().len() + 32;
    anyhow::ensure!(
        folders.iter().map(length).sum::<usize>() <= MAX_NAMES,
        "too many folders of this project have their repository in another place"
    );
    // Git takes the first word after `diff` for a revision or a file, and after `--` only
    // for a file. So there is none if the call has words without it.
    let is_word = |arg: &OsString| !arg.as_encoded_bytes().starts_with(b"-");
    let has_words = arguments(&args).1.iter().any(is_word);
    if !args.iter().any(|arg| arg == "--") && !(subcommand == Subcommand::Diff && has_words) {
        args.push("--".into());
    }
    // Without other names, Git leaves these out of the whole project.
    for folder in folders {
        let mut name = OsString::from(":(top,exclude,literal)");
        name.push(git_name(&folder.path));
        args.push(name);
    }
    remove_ignored(&mut args);
    Ok(args)
}

/// Whether a stash has only options that name no files.
fn stashes_everything(args: &[OsString]) -> bool {
    let mut options = arguments(args).1.iter();
    while let Some(option) = options.next() {
        match option.to_str() {
            Some("push" | "-u" | "--include-untracked" | "-q" | "--quiet") => {}
            Some("-k" | "--keep-index") => {}
            Some("-m" | "--message") => {
                options.next();
            }
            _ => return false,
        }
    }
    true
}

/// For ignored files, Git looks into an ignored folder even if it is left out.
fn remove_ignored(args: &mut Vec<OsString>) {
    let mut options = true;
    args.retain(|arg| {
        options &= arg != "--";
        !options || !arg.to_string_lossy().starts_with("--ignored")
    });
}

/// Git takes `/` between folders everywhere.
fn git_name(path: &Path) -> OsString {
    if cfg!(windows) {
        path.to_string_lossy().replace('\\', "/").into()
    } else {
        path.as_os_str().to_owned()
    }
}

type Project = Arc<Mutex<Option<(Instant, Search)>>>;
static PROJECTS: LazyLock<Mutex<HashMap<PathBuf, Project>>> = LazyLock::new(Mutex::default);

/// The folders to leave out. Several requests at once share one search, and a later one
/// reads only what has changed.
fn known_folders(directory: &Path) -> io::Result<Vec<Folder>> {
    let directory = std::path::absolute(directory)?;
    let project = {
        let mut projects = PROJECTS.lock().unwrap_or_else(|error| error.into_inner());
        if projects.len() >= MAX_PROJECTS && !projects.contains_key(&directory) {
            projects.clear();
        }
        projects.entry(directory.clone()).or_default().clone()
    };
    let mut known = project.lock().unwrap_or_else(|error| error.into_inner());
    let (since, search) = match known.take() {
        Some((since, before)) if since.elapsed() < MAX_AGE => (since, before.again()?),
        _ => match Search::new(&directory)? {
            Some(search) => (Instant::now(), search),
            None => return Ok(Vec::new()),
        },
    };
    let folders = search.found.clone();
    *known = Some((since, search));
    Ok(folders)
}

/// When a file was changed. It counts as changed again if that was just before it was
/// read, because not all disks keep the exact time.
#[derive(Clone, Copy)]
struct Stamp {
    changed: Option<SystemTime>,
    read: SystemTime,
}

impl Stamp {
    fn of(path: &Path) -> Self {
        let metadata = path.symlink_metadata();
        Self {
            read: SystemTime::now(),
            changed: metadata.and_then(|metadata| metadata.modified()).ok(),
        }
    }

    fn is_same(&self, later: &Self) -> bool {
        let settled = |changed| {
            let age = self.read.duration_since(changed);
            age.is_ok_and(|age| age > Duration::from_secs(2))
        };
        self.changed == later.changed && self.changed.is_none_or(settled)
    }
}

/// What a search has found in one checkout, and what it can use again.
///
/// Git reads the `.git` in every folder that it finds in a folder it goes into. It goes
/// into those with tracked files, and into others that are not ignored.
struct Search {
    root: PathBuf,
    index: Stamp,
    exclude: Stamp,
    tracked: Tracked,
    submodules: HashMap<PathBuf, Search>,
    listings: HashMap<PathBuf, Listing>,
    ignored: HashMap<PathBuf, bool>,
    found: Vec<Folder>,
}

impl Search {
    /// From the top of the checkout that Git finds, which can be further up than the next
    /// `.git`. `None` without one.
    fn new(directory: &Path) -> io::Result<Option<Self>> {
        let (root, tracked) = thread::scope(|scope| {
            let tracked = scope.spawn(|| Tracked::read(directory));
            let root = git(directory)
                .args(["rev-parse", "--show-toplevel"])
                .output();
            (root, tracked.join().expect("the list of files is read"))
        });
        let output = root?;
        let root = output.stdout.strip_suffix(b"\n").unwrap_or_default();
        if root.is_empty() {
            return match git_checkout_root(directory) {
                Some(_) => Err(failed("rev-parse", &output)),
                None => Ok(None),
            };
        }
        let root = file_name(root);
        let (_, exclude) = lists(&root);
        let search = Self {
            root,
            // Not from before the list of files, so the next search reads that again.
            index: Stamp::of(Path::new("")),
            exclude,
            tracked: tracked?,
            submodules: HashMap::new(),
            listings: HashMap::new(),
            ignored: HashMap::new(),
            found: Vec::new(),
        };
        search.walk().map(Some)
    }

    fn again(mut self) -> io::Result<Self> {
        let (index, exclude) = lists(&self.root);
        if !self.index.is_same(&index) {
            self.tracked = Tracked::read(&self.root)?;
            self.index = index;
        }
        if !self.exclude.is_same(&exclude) {
            self.ignored.clear();
            self.exclude = exclude;
        }
        self.walk()
    }

    fn walk(mut self) -> io::Result<Self> {
        self.found.clear();
        self.walk_submodules();
        let mut before = std::mem::take(&mut self.listings);
        let mut answers = std::mem::take(&mut self.ignored);
        let mut level = vec![PathBuf::new()];
        while !level.is_empty() {
            let known = level.iter().map(|folder| before.remove(folder)).collect();
            let listings = read_level(&self.root, &level, known);
            if listings.iter().any(|listing| listing.new_rules) {
                answers.clear();
            }
            let (mut next, mut untracked) = (Vec::new(), Vec::new());
            for (folder, listing) in level.into_iter().zip(listings) {
                for child in &listing.folders {
                    let path = folder.join(&child.name);
                    if self.tracked.submodules.contains(&path) {
                        continue;
                    }
                    if child.is_elsewhere {
                        self.found.push(Folder {
                            path,
                            ignored: false,
                        });
                    } else if self.tracked.folders.contains(&path) {
                        next.push(path);
                    } else {
                        untracked.push(path);
                    }
                }
                self.listings.insert(folder, listing);
            }
            let (known, new): (Vec<_>, Vec<_>) = untracked
                .into_iter()
                .partition(|path| answers.contains_key(path));
            let ignored = ignored(&self.root, &new)?;
            let known = known.into_iter().map(|path| {
                let ignored = answers[&path];
                (path, ignored)
            });
            for (path, ignored) in known.chain(new.into_iter().zip(ignored)) {
                if !ignored {
                    next.push(path.clone());
                }
                self.ignored.insert(path, ignored);
            }
            level = next;
        }
        let paths: Vec<_> = self
            .found
            .iter()
            .map(|folder| folder.path.clone())
            .collect();
        for (folder, ignored) in self.found.iter_mut().zip(ignored(&self.root, &paths)?) {
            folder.ignored = ignored;
        }
        Ok(self)
    }

    /// Git asks for the changes in a submodule with a run of its own, so it is left out
    /// as a whole.
    fn walk_submodules(&mut self) {
        let mut before = std::mem::take(&mut self.submodules);
        for path in &self.tracked.submodules {
            let place = self.root.join(path);
            if place.join(".git").symlink_metadata().is_err() {
                continue;
            }
            let search = is_local_checkout(&place).then(|| match before.remove(path) {
                Some(search) => search.again().map(Some),
                None => Search::new(&place),
            });
            match search {
                Some(Ok(Some(search))) => {
                    let stays = search.found.is_empty();
                    self.submodules.insert(path.clone(), search);
                    if stays {
                        continue;
                    }
                }
                Some(Err(error)) => crate::log_warn!(
                    "Git shows no changes in the submodule {}: {error}",
                    place.display()
                ),
                _ => {}
            }
            self.found.push(Folder {
                path: path.clone(),
                ignored: false,
            });
        }
    }
}

/// The times of Git's own lists: of the tracked files, and of the ignored ones.
fn lists(root: &Path) -> (Stamp, Stamp) {
    let git = git_directory(root).unwrap_or_default();
    let common = git_common_directory(&git).unwrap_or_default();
    (
        Stamp::of(&git.join("index")),
        Stamp::of(&common.join("info/exclude")),
    )
}

/// The folders in a folder.
struct Listing {
    stamp: Stamp,
    /// Its `.gitignore`.
    rules: Option<Stamp>,
    new_rules: bool,
    folders: Vec<Child>,
}

struct Child {
    name: OsString,
    is_elsewhere: bool,
}

fn read_level(root: &Path, level: &[PathBuf], known: Vec<Option<Listing>>) -> Vec<Listing> {
    let threads = thread::available_parallelism().map_or(1, |threads| threads.get().min(8));
    let size = level.len().div_ceil(threads).max(64);
    let mut work = Vec::new();
    let mut known = known.into_iter();
    for folders in level.chunks(size) {
        work.push((folders, known.by_ref().take(size).collect::<Vec<_>>()));
    }
    let read = |(folders, known): (&[PathBuf], Vec<Option<Listing>>)| -> Vec<Listing> {
        let places = folders.iter().map(|folder| root.join(folder));
        places
            .zip(known)
            .map(|(place, known)| Listing::read(&place, known))
            .collect()
    };
    let last = work.pop();
    thread::scope(|scope| {
        let others: Vec<_> = work
            .into_iter()
            .map(|work| scope.spawn(move || read(work)))
            .collect();
        let last = last.map(read).unwrap_or_default();
        let others = others.into_iter().map(|other| other.join());
        let mut listings: Vec<_> = others
            .flat_map(|other| other.expect("folders are read"))
            .collect();
        listings.extend(last);
        listings
    })
}

impl Listing {
    fn read(place: &Path, known: Option<Self>) -> Self {
        // Before the folder is read, so that a later change counts.
        let stamp = Stamp::of(place);
        let rules_before = known.as_ref().map(|known| known.rules);
        let mut listing = match known {
            Some(known) if known.stamp.is_same(&stamp) => known,
            _ => Self::read_names(place, stamp),
        };
        listing.rules = listing.rules.map(|_| Stamp::of(&place.join(".gitignore")));
        listing.new_rules = match (rules_before.flatten(), &listing.rules) {
            (Some(before), Some(rules)) => !before.is_same(rules),
            (before, rules) => before.is_some() || rules.is_some(),
        };
        for child in &mut listing.folders {
            let place = place.join(&child.name);
            child.is_elsewhere =
                place.join(".git").symlink_metadata().is_ok() && !is_local_checkout(&place);
        }
        listing
    }

    fn read_names(place: &Path, stamp: Stamp) -> Self {
        let mut listing = Self {
            stamp,
            rules: None,
            new_rules: false,
            folders: Vec::new(),
        };
        // Git can't go into a folder that can't be read, either.
        for entry in std::fs::read_dir(place).into_iter().flatten().flatten() {
            let name = entry.file_name();
            if name == ".gitignore" {
                listing.rules = Some(stamp);
            } else if name != ".git" && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                listing.folders.push(Child {
                    name,
                    is_elsewhere: false,
                });
            }
        }
        listing
    }
}

struct Tracked {
    folders: HashSet<PathBuf>,
    submodules: HashSet<PathBuf>,
}

impl Tracked {
    fn read(root: &Path) -> io::Result<Self> {
        let args = ["ls-files", "--stage", "-z", "--full-name", "--", ":(top)"];
        let output = git(root).args(args).output()?;
        if !output.status.success() {
            return Err(failed("ls-files", &output));
        }
        let (mut folders, mut submodules) = (HashSet::new(), HashSet::new());
        for line in output.stdout.split(|byte| *byte == 0) {
            let Some(tab) = line.iter().position(|byte| *byte == b'\t') else {
                continue;
            };
            let path = file_name(&line[tab + 1..]);
            for folder in path.ancestors().skip(1) {
                if !folders.insert(folder.to_owned()) {
                    break;
                }
            }
            if line.starts_with(b"160000 ") {
                submodules.insert(path);
            }
        }
        Ok(Self {
            folders,
            submodules,
        })
    }
}

/// Which of these folders Git ignores.
fn ignored(root: &Path, folders: &[PathBuf]) -> io::Result<Vec<bool>> {
    if folders.is_empty() {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    for folder in folders {
        // With `./`, a name can't start with a sign that Git reads as more than a name.
        names.extend_from_slice(b"./");
        names.extend_from_slice(git_name(folder).as_encoded_bytes());
        names.push(0);
    }
    let mut child = git(root)
        .args([
            "check-ignore",
            "--no-index",
            "--stdin",
            "-z",
            "--verbose",
            "--non-matching",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take();
    let output = thread::scope(|scope| {
        // Git answers while it reads.
        scope.spawn(move || stdin.as_mut().map(|stdin| stdin.write_all(&names)));
        child.wait_with_output()
    })?;
    // The list, the line and the rule that count for a folder, and its name.
    let fields: Vec<_> = output.stdout.split(|byte| *byte == 0).collect();
    let (answers, _) = fields.as_chunks::<4>();
    if answers.len() != folders.len() {
        return Err(failed("check-ignore", &output));
    }
    Ok(answers
        .iter()
        .map(|[_, _, rule, _]| !rule.is_empty() && !rule.starts_with(b"!"))
        .collect())
}

fn failed(command: &str, output: &Output) -> io::Error {
    let message = String::from_utf8_lossy(&output.stderr);
    io::Error::other(format!(
        "git {command}: {}: {}",
        output.status,
        message.trim()
    ))
}

fn git(root: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(root)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null());
    command
}

#[cfg(unix)]
fn file_name(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt as _;
    std::ffi::OsStr::from_bytes(bytes).into()
}

#[cfg(not(unix))]
fn file_name(bytes: &[u8]) -> PathBuf {
    // As in the names of the folders, such as `C:\\a\\b`.
    String::from_utf8_lossy(bytes).replace('/', "\\").into()
}

/// These need no pipe, so they run on Windows too.
#[cfg(test)]
mod project_tests {
    use std::fs;

    use super::*;

    const STATUS: [&str; 4] = ["status", "--porcelain=v1", "-z", "--untracked-files=all"];

    fn run(root: &Path, args: impl IntoIterator<Item = impl Into<OsString>>) -> String {
        let mut git = git(root);
        git.args(["-c", "user.name=a", "-c", "user.email=a@example.invalid"]);
        git.args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "protocol.file.allow=always",
        ]);
        let output = git.args(args.into_iter().map(Into::into)).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn project(root: &Path) {
        fs::create_dir(root).unwrap();
        run(root, ["init", "-q", "-b", "main"]);
        fs::write(root.join("tracked"), "one\n").unwrap();
        run(root, ["add", "."]);
        run(root, ["commit", "-qm", "one"]);
    }

    /// As the editor names a project, and as the user can.
    fn both_names(root: &Path) -> [PathBuf; 2] {
        [root.to_owned(), root.canonicalize().unwrap()]
    }

    #[test]
    fn status_leaves_out_checkouts_of_another_computer() {
        let place = tempfile::tempdir().unwrap();
        let root = place.path().join("project");
        project(&root);
        let folders = ["a b", "deep/er/two", "one"];
        for folder in folders {
            let folder = root.join(folder);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("inside"), "").unwrap();
            fs::write(folder.join(".git"), "gitdir: //host.example/share/x\n").unwrap();
        }
        fs::write(root.join("deep/new"), "").unwrap();
        fs::write(root.join("new one"), "").unwrap();

        for root in both_names(&root) {
            let mut found: Vec<_> = known_folders(&root).unwrap();
            found.sort_by(|one, two| one.path.cmp(&two.path));
            let expected = folders.map(|path| Folder {
                path: path.split('/').collect(),
                ignored: false,
            });
            assert_eq!(found, expected);

            let mut args = limit(&root, STATUS.map(OsString::from).to_vec()).unwrap();
            assert_eq!(run(&root, args.clone()), "?? deep/new\0?? new one\0");
            let mut names = args.split_off(STATUS.len());
            names.sort();
            let left_out = folders.map(|folder| format!(":(top,exclude,literal){folder}").into());
            let mut expected: Vec<OsString> = vec!["--".into()];
            expected.extend(left_out);
            expected.sort();
            assert_eq!(names, expected);
        }
    }

    #[test]
    fn worktrees_and_submodules_need_no_other_arguments() {
        let place = tempfile::tempdir().unwrap();
        let (root, source) = (place.path().join("project"), place.path().join("source"));
        project(&root);
        project(&source);
        run(&root, ["submodule", "add", "-q", "../source", "submodule"]);
        run(&root, ["commit", "-qm", "two"]);
        run(&root, ["worktree", "add", "-q", "worktree"]);
        for folder in ["submodule", "worktree"] {
            assert!(root.join(folder).join(".git").is_file());
        }
        let worktree = root.join("worktree");
        for root in both_names(&root).into_iter().chain(both_names(&worktree)) {
            let args = STATUS.map(OsString::from).to_vec();
            assert_eq!(limit(&root, args.clone()).unwrap(), args);
            // Now with what the first search has found.
            assert_eq!(limit(&root, args.clone()).unwrap(), args);
        }
    }

    #[test]
    fn a_failed_search_says_why() {
        let place = tempfile::tempdir().unwrap();
        let root = place.path().join("project");
        project(&root);
        fs::write(root.join(".git/index"), "no index").unwrap();
        let error = known_folders(&root).unwrap_err().to_string();
        assert!(error.starts_with("git ls-files: "), "{error}");
        assert!(error.contains("index"), "{error}");
        let error = limit(&root, STATUS.map(OsString::from).to_vec()).unwrap_err();
        assert!(error.to_string().contains("git ls-files: "), "{error}");

        fs::write(root.join(".git/HEAD"), "no branch").unwrap();
        let error = known_folders(&root).unwrap_err().to_string();
        assert!(error.starts_with("git rev-parse: "), "{error}");
        assert!(known_folders(place.path()).unwrap().is_empty());
    }
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use std::{
        fs,
        os::unix::fs::OpenOptionsExt as _,
        sync::atomic::{AtomicBool, Ordering},
    };

    use super::*;

    /// A project beside a folder that no Git should read.
    pub(crate) struct Place {
        folder: tempfile::TempDir,
        released: Arc<AtomicBool>,
        writer: thread::JoinHandle<bool>,
    }

    impl Place {
        pub(crate) fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let other = folder.path().join("other");
            for name in ["objects", "refs"] {
                fs::create_dir_all(other.join(name)).unwrap();
            }
            let head = other.join("HEAD");
            nix::unistd::mkfifo(&head, nix::sys::stat::Mode::S_IRWXU).unwrap();
            let released = Arc::new(AtomicBool::new(false));
            let is_released = released.clone();
            // Answers everybody who reads the file, so that no Git waits for ever.
            let writer = thread::spawn(move || {
                let mut was_read = false;
                loop {
                    let mut head = fs::OpenOptions::new().write(true).open(&head).unwrap();
                    if is_released.load(Ordering::SeqCst) {
                        return was_read;
                    }
                    was_read = true;
                    let _ = head.write_all(b"ref: refs/heads/main\n");
                    drop(head);
                    // Until the reader has seen the end.
                    thread::sleep(Duration::from_millis(50));
                }
            });
            let place = Self {
                folder,
                released,
                writer,
            };
            fs::create_dir(place.root()).unwrap();
            place.git(&["init", "-q", "-b", "main"]);
            place.write(".gitignore", "ignored/\n");
            place.write("tracked", "one\n");
            place.git(&["add", "."]);
            place.commit();
            place
        }

        pub(crate) fn root(&self) -> PathBuf {
            self.folder.path().join("project")
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.root().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        /// `//tmp/x` is the same place as `/tmp/x` here, written like a share.
        pub(crate) fn lead_elsewhere(&self, folder: &str) {
            let other = self.folder.path().join("other");
            self.write(&format!("{folder}/file"), "");
            self.write(
                &format!("{folder}/.git"),
                &format!("gitdir: /{}\n", other.display()),
            );
        }

        fn git(&self, args: &[&str]) -> std::process::Output {
            self.run(args.iter().map(OsString::from).collect())
        }

        fn run(&self, args: Vec<OsString>) -> std::process::Output {
            let mut git = git(&self.root());
            git.args(["-c", "user.name=a", "-c", "user.email=a@example.invalid"]);
            git.args(["-c", "commit.gpgsign=false"]);
            git.args(args).output().unwrap()
        }

        fn commit(&self) {
            assert!(self.git(&["commit", "-qm", "one"]).status.success());
        }

        fn limit(&self, args: &[&str]) -> Vec<OsString> {
            limit(&self.root(), args.iter().map(OsString::from).collect()).unwrap()
        }

        fn limited(&self, args: &[&str]) -> String {
            let output = self.run(self.limit(args));
            assert!(output.status.success(), "{args:?}: {output:?}");
            String::from_utf8(output.stdout).unwrap()
        }

        /// Whether somebody has read the other repository.
        pub(crate) fn was_read(self) -> bool {
            self.released.store(true, Ordering::SeqCst);
            // Lets the writer go on, if nobody has.
            let _reader = fs::OpenOptions::new()
                .read(true)
                .custom_flags(nix::fcntl::OFlag::O_NONBLOCK.bits())
                .open(self.folder.path().join("other/HEAD"))
                .unwrap();
            self.writer.join().unwrap()
        }
    }

    const FOR_THE_TREE: &[&str] = &[
        "status",
        "--porcelain=v1",
        "-z",
        "--ignored=matching",
        "--untracked-files=normal",
    ];
    const RUNS: &[&[&str]] = &[
        FOR_THE_TREE,
        &["status", "--porcelain=v1", "--untracked-files=normal"],
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "--show-stash",
            "-z",
            "--untracked-files=all",
        ],
        &["diff", "--numstat", "-z", "--no-ext-diff"],
        &[
            "-c",
            "core.quotePath=false",
            "diff",
            "--unified=0",
            "--",
            "tracked",
        ],
    ];

    #[test]
    fn git_reads_only_the_checkouts_of_the_project() {
        for folder in [
            "one",
            "a/b/c/one",
            "a b",
            ":(top)one",
            ":!one",
            "!one",
            "one*",
            "[o]ne",
            "-one",
            "\"one\"",
            "new\nline",
            "ü/one",
            "ignored",
            "ignored/one",
        ] {
            let place = Place::new();
            place.write("tracked", "two\n");
            // Beside `one*` and `[o]ne`, if they were patterns.
            for new in ["new one", "one new", "one"] {
                if !folder.starts_with(new) {
                    place.write(new, "");
                }
            }
            place.write("ignored/tracked", "");
            place.git(&["add", "-f", "ignored/tracked"]);
            place.commit();
            place.write("tracked", "three\n");
            place.lead_elsewhere(folder);
            for args in RUNS {
                let shown = place.limited(args);
                assert!(shown.contains("tracked"), "{folder:?} {args:?}: {shown}");
                if args.contains(&"status") {
                    let names: Vec<_> = shown.split(['\0', '\n']).collect();
                    let is_shown = |new: &str| {
                        let new = [
                            format!("?? {new}"),
                            format!("?? \"{new}\""),
                            format!("? {new}"),
                        ];
                        names.iter().any(|name| new.iter().any(|new| name == new))
                    };
                    assert!(is_shown("new one"), "{folder:?} {args:?}: {shown}");
                    assert!(is_shown("one new"), "{folder:?} {args:?}: {shown}");
                    let is_name = folder.starts_with("one");
                    assert!(is_name || is_shown("one"), "{folder:?} {args:?}: {shown}");
                    assert!(!shown.contains("file"), "{folder:?} {args:?}: {shown}");
                }
            }
            assert!(!place.was_read(), "{folder:?}");
        }
    }

    #[test]
    fn the_check_sees_a_git_that_reads_more() {
        let place = Place::new();
        place.lead_elsewhere("one");
        place.git(FOR_THE_TREE);
        assert!(place.was_read());
    }

    #[test]
    fn submodules_stay_in_the_project() {
        for inside in ["", "/a/one"] {
            let place = Place::new();
            let submodule = place.root().join("submodule");
            fs::create_dir(&submodule).unwrap();
            let in_submodule = |args: &[&str]| {
                let mut git = git(&submodule);
                git.args(["-c", "user.name=a", "-c", "user.email=a@example.invalid"]);
                git.args(["-c", "commit.gpgsign=false"]);
                assert!(git.args(args).output().unwrap().status.success());
            };
            in_submodule(&["init", "-q"]);
            in_submodule(&["commit", "-q", "--allow-empty", "-m", "one"]);
            place.git(&["add", "submodule"]);
            place.commit();
            assert_eq!(place.limit(FOR_THE_TREE), FOR_THE_TREE);

            if inside.is_empty() {
                fs::remove_dir_all(submodule.join(".git")).unwrap();
            }
            place.write("tracked", "two\n");
            place.lead_elsewhere(&format!("submodule{inside}"));
            for args in RUNS {
                assert!(
                    place.limited(args).contains("tracked"),
                    "{inside:?} {args:?}"
                );
            }
            assert!(!place.was_read(), "{inside:?}");
        }
    }

    #[test]
    fn an_ordinary_project_keeps_its_arguments() {
        let place = Place::new();
        let checkout = place.root().join("checkout");
        assert!(place.git(&["init", "-q", "checkout"]).status.success());
        assert!(checkout.join(".git").is_dir());
        place.git(&["worktree", "add", "-q", "worktree"]);
        assert!(place.root().join("worktree/.git").is_file());
        // Not a repository, and Git can't list its files.
        fs::create_dir_all(place.root().join("broken/.git")).unwrap();
        for args in RUNS {
            assert_eq!(place.limit(args), *args);
        }
        for args in [
            &["stash", "pop"][..],
            &["commit", "-F", "-"],
            &["merge", "--continue"],
        ] {
            assert_eq!(place.limit(args), args);
        }
        for args in [&["log"][..], &["diff", "--cached"], &["stash", "push"]] {
            assert!(!concerns(
                &args.iter().map(OsString::from).collect::<Vec<_>>()
            ));
        }
        assert!(!place.was_read());
    }

    #[test]
    fn a_later_change_counts_at_once() {
        let place = Place::new();
        // New ones count as changed for a while.
        fs::remove_file(place.root().join(".git/info/exclude")).unwrap();
        place.write("a/b/file", "");
        place.write("ignored/a/file", "");
        assert_eq!(place.limit(FOR_THE_TREE), FOR_THE_TREE);
        place.lead_elsewhere("a/b/one");
        assert_eq!(place.limit(FOR_THE_TREE).len(), FOR_THE_TREE.len() + 1);
        // Now Git goes into the folder that it has ignored.
        place.lead_elsewhere("ignored/a/two");
        assert_eq!(place.limit(FOR_THE_TREE).len(), FOR_THE_TREE.len() + 1);
        place.write(".gitignore", "other/\n");
        assert_eq!(place.limit(FOR_THE_TREE).len(), FOR_THE_TREE.len() + 2);
        fs::remove_file(place.root().join("a/b/one/.git")).unwrap();
        fs::remove_file(place.root().join("ignored/a/two/.git")).unwrap();
        assert_eq!(place.limit(FOR_THE_TREE), FOR_THE_TREE);
        // An ignored folder, whose own `.git` Git reads.
        place.write(".gitignore", "ignored/\n");
        assert_eq!(place.limit(FOR_THE_TREE), FOR_THE_TREE);
        place.lead_elsewhere("ignored");
        assert_eq!(place.limit(FOR_THE_TREE).len(), FOR_THE_TREE.len() + 1);
        assert!(!place.was_read());
    }

    #[test]
    fn a_stash_takes_all_or_nothing() {
        let args = ["stash", "push", "--include-untracked"];
        let place = Place::new();
        place.write("tracked", "two\n");
        place.write("new", "new\n");
        place.lead_elsewhere("one");
        place.limited(&args);
        let read = |name: &str| fs::read_to_string(place.root().join(name));
        assert_eq!(read("tracked").unwrap(), "one\n");
        assert!(read("new").is_err() && read("one/file").is_ok());
        place.limited(&["stash", "apply", "stash@{0}"]);
        assert_eq!(read("new").unwrap(), "new\n");
        place.git(&["reset", "-q", "--hard"]);
        fs::remove_file(place.root().join("new")).unwrap();
        place.limited(&["stash", "pop"]);
        assert_eq!(
            (read("tracked").unwrap(), read("new").unwrap()),
            ("two\n".into(), "new\n".into())
        );

        place.lead_elsewhere("ignored");
        let args = args.iter().map(OsString::from).collect();
        let message = limit(&place.root(), args).unwrap_err().to_string();
        assert!(message.starts_with("Git can't stash these untracked files"));
        assert!(!place.was_read());
    }

    #[test]
    fn a_message_for_an_editor_is_without_a_status() {
        for command in ["merge", "cherry-pick", "rebase", "commit"] {
            let place = Place::new();
            place.git(&["switch", "-qc", "side"]);
            place.write("tracked", "side\n");
            place.git(&["commit", "-qam", "side"]);
            place.git(&["switch", "-q", "main"]);
            place.write("tracked", "main\n");
            place.git(&["commit", "-qam", "main"]);
            let next = if command == "commit" {
                "--amend"
            } else {
                assert!(!place.git(&[command, "side"]).status.success());
                "--continue"
            };
            place.write("tracked", "both\n");
            place.git(&["add", "tracked"]);
            place.lead_elsewhere("one");
            place.limited(&["-c", "core.editor=true", command, next]);
            assert_eq!(
                place.git(&["diff", "--quiet", "HEAD"]).status.code(),
                Some(0)
            );
            assert!(!place.was_read(), "{command}");
        }
    }

    #[test]
    fn a_call_keeps_the_files_and_revisions_that_it_names() {
        let place = Place::new();
        for name in ["a", "b", "folder/a", ":(top,exclude,literal)one"] {
            place.write(name, "one\n");
        }
        place.git(&["--literal-pathspecs", "add", "."]);
        place.commit();
        for name in ["a", "b", "folder/a"] {
            place.write(name, "two\n");
        }
        place.write("folder/new", "");
        place.write("new", "");
        place.write("order", "b\na\n");
        let calls: &[&[&str]] = &[
            &["diff", "--name-only"],
            &["diff", "--name-only", "a"],
            &["diff", "--name-only", "HEAD"],
            &["diff", "--name-only", "HEAD", "a"],
            &["diff", "--name-only", "HEAD~1", "HEAD"],
            &["diff", "--name-only", "HEAD~1..HEAD", "--", "b"],
            &["diff", "--name-only", "-O", "order"],
            &["diff", "--name-only", "-O", "order", "a", "b"],
            &["diff", "--name-only", "-G", "two", "HEAD", "folder"],
            &["diff", "--name-only", "HEAD", "--"],
            &["status", "--short"],
            &["status", "--short", "a"],
            &["status", "--short", "folder"],
            &["status", "--short", "a", "new"],
            &["status", "--short", "--", "a"],
        ];
        let show = |args: Vec<OsString>| {
            let output = place.run(args.clone());
            assert!(output.status.success(), "{args:?}: {output:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        let before = calls
            .iter()
            .map(|call| place.limited(call))
            .collect::<Vec<_>>();
        assert_eq!(before[1], "a\n");
        for folder in ["one", "folder/one"] {
            place.lead_elsewhere(folder);
        }
        for (call, before) in calls.iter().zip(before) {
            let args = place.limit(call);
            assert!(args.len() > call.len(), "{call:?}");
            assert_eq!(show(args), before, "{call:?}");
        }
        assert!(!place.was_read());
    }

    #[test]
    fn git_does_not_run_if_it_can_not_be_told_what_to_leave_out() {
        let folder = Folder {
            path: "a".repeat(100).into(),
            ignored: false,
        };
        let limit = |args: &[&str], count| {
            let args: Vec<_> = args.iter().map(OsString::from).collect();
            limit_to(
                &vec![folder.clone(); count],
                subcommand(&args).unwrap(),
                args,
            )
        };
        assert!(limit(FOR_THE_TREE, 100).is_ok());
        assert!(limit(FOR_THE_TREE, 200).is_err());
        assert!(limit(&["stash", "-u"], 1).is_ok());
        assert!(limit(&["stash", "push", "-u", "-m", "a"], 1).is_ok());
        for args in [
            &["stash", "push", "-u", "a"][..],
            &["stash", "push", "-u", "--", "a"],
            &["stash", "save", "-u", "a"],
            &["stash", "push", "--all"],
        ] {
            assert!(limit(args, 1).is_err(), "{args:?}");
        }
    }
}
