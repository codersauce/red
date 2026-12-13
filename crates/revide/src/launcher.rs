//! Decide what to open before starting Red. A launcher must never claim
//! a workspace, load project plugins or start an LSP for its incidental cwd.
use anyhow::{ensure, Context, Result};
use eframe::egui;
use red::{
    cli::Args,
    config::{write_config_atomically, Config},
    session::WorkspaceSession,
    utils::expand_user_path,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::mpsc,
};

pub fn desktop_launch(requested: bool) -> bool {
    if requested {
        return true;
    }
    #[cfg(target_os = "macos")]
    {
        use std::io::IsTerminal;
        // A terminal supplies a meaningful cwd, even when launching a bundle.
        if std::io::stdin().is_terminal() || std::io::stdout().is_terminal() {
            return false;
        }
        if std::env::current_dir().is_ok_and(|p| p == Path::new("/"))
            || std::env::current_exe()
                .ok()
                .and_then(|p| {
                    p.ancestors()
                        .nth(3)
                        .map(|p| p.extension().is_some_and(|ext| ext == "app"))
                })
                .unwrap_or(false)
        {
            return true;
        }
    }
    // Installed shortcuts pass --desktop. Explorer also launches a portable
    // copy with the executable's own directory as its working directory.
    #[cfg(windows)]
    if let (Ok(dir), Ok(exe)) = (std::env::current_dir(), std::env::current_exe()) {
        return exe.parent() == Some(dir.as_path());
    }
    false
}

pub enum Startup {
    Explicit,
    Choose,
    Restore(String),
}

pub fn startup(args: &Args, chooser: bool, remember: bool) -> Startup {
    if args.root.is_some() || args.resume || !args.files.is_empty() {
        return Startup::Explicit;
    }
    if chooser || !remember {
        return Startup::Choose;
    }
    // Imported Red session history is never an automatic launch request.
    Recents::read(&Recents::path())
        .ok()
        .flatten()
        .and_then(|history| history.last_workspace)
        .filter(|path| path.is_absolute())
        .and_then(|path| path.into_os_string().into_string().ok())
        .map_or(Startup::Choose, Startup::Restore)
}

fn expand(value: &str) -> Result<PathBuf> {
    if Path::new(value).is_absolute() {
        return Ok(value.into());
    }
    // Red's portable home syntax is ~/, including on Windows.
    #[cfg(windows)]
    let normalized = value.replace('\\', "/");
    #[cfg(windows)]
    let value = normalized.as_str();
    expand_user_path(value)
}

pub fn start_dir(value: &str) -> Option<PathBuf> {
    expand(value).ok().filter(|p| p.is_absolute() && p.is_dir())
}

pub fn base(value: &str) -> Option<PathBuf> {
    start_dir(value).or_else(|| start_dir("~"))
}

pub fn display(path: &Path) -> String {
    if let Ok(home) = expand_user_path("~") {
        if let Ok(suffix) = path.strip_prefix(home) {
            return Path::new("~").join(suffix).display().to_string();
        }
    }
    path.display().to_string()
}

pub fn resolve(text: &str, base: Option<&Path>) -> Result<PathBuf> {
    let path = expand(text)?;
    if path.is_absolute() {
        Ok(path)
    } else {
        Ok(base
            .context("Choose a starting folder or enter an absolute path.")?
            .join(path))
    }
}

pub struct Target {
    pub root: String,
    pub files: Vec<String>,
}

impl Target {
    pub fn open(paths: Vec<PathBuf>) -> Result<Self> {
        let first = paths.first().context("Select a folder or file.")?;
        ensure!(
            paths.iter().all(|p| p.is_absolute()),
            "Choose an absolute path."
        );
        ensure!(
            paths.iter().all(|p| p.is_dir() || p.is_file()),
            "That location is unavailable. Choose another path."
        );
        let folder = first.is_dir();
        if paths.len() > 1 {
            ensure!(
                paths.iter().all(|p| p.is_file()),
                "Open one workspace at a time."
            );
        }
        let root = if folder {
            first.as_path()
        } else {
            first.parent().context("File has no parent folder.")?
        };
        let root = root
            .to_str()
            .context("Folder name is not valid UTF-8.")?
            .to_owned();
        let files = if folder {
            Vec::new()
        } else {
            paths
                .into_iter()
                .map(|p| {
                    p.into_os_string()
                        .into_string()
                        .map_err(|_| anyhow::anyhow!("File name is not valid UTF-8."))
                })
                .collect::<Result<_>>()?
        };
        Ok(Self { root, files })
    }
    pub fn apply(self, args: &mut Args) {
        args.root = Some(self.root);
        args.files = self.files;
    }
}

const LIMIT: usize = 12;
#[derive(Serialize, Deserialize, Debug, Default)]
pub struct Recents {
    pub folders: Vec<PathBuf>,
    last_workspace: Option<PathBuf>,
}
impl Recents {
    fn path() -> PathBuf {
        Config::path("revide-recent.toml")
    }
    fn from_saved(path: &Path) -> Self {
        Self {
            last_workspace: None,
            folders: WorkspaceSession::recent(path.parent().unwrap_or(Path::new(".")), LIMIT),
        }
    }

    fn read(path: &Path) -> Result<Option<Self>> {
        match fs::read_to_string(path) {
            Ok(text) => {
                let mut history: Self = toml::from_str(&text)?;
                history.folders.truncate(LIMIT);
                Ok(Some(history))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn load() -> Result<Self> {
        let path = Self::path();
        Ok(Self::read(&path)?.unwrap_or_else(|| Self::from_saved(&path)))
    }

    // Read again under the preference lock to avoid overwriting the
    // history saved by a different window since the chooser was drawn.
    fn update(path: &Path, edit: impl FnOnce(&mut Self)) -> Result<()> {
        write_config_atomically(path, |text| {
            let mut items: Self = if text.is_empty() {
                Self::from_saved(path)
            } else {
                toml::from_str(text)?
            };
            edit(&mut items);
            items.folders.truncate(LIMIT);
            Ok(toml::to_string_pretty(&items)?)
        })
    }

    fn record_at(path: &Path, folder: PathBuf) -> Result<()> {
        Self::update(path, |history| {
            history.last_workspace = Some(folder.clone());
            let folders = &mut history.folders;
            folders.retain(|old| old != &folder);
            folders.insert(0, folder);
        })
    }

    pub fn record() -> Option<PathBuf> {
        // Do this only after the editor has successfully initialized.
        if let Ok(root) = std::env::current_dir().and_then(fs::canonicalize) {
            if root.parent().is_some() {
                if let Err(e) = Self::record_at(&Self::path(), root.clone()) {
                    eprintln!("Could not remember this workspace: {e:#}");
                } else {
                    return Some(root);
                }
            }
        }
        None
    }

    fn forget_target(&mut self, folder: &Path) {
        if self.last_workspace.as_deref() == Some(folder) {
            self.last_workspace = None;
        }
    }

    pub fn close(folder: &Path) -> Result<()> {
        Self::update(&Self::path(), |history| history.forget_target(folder))
    }

    pub fn remove(folder: &Path) -> Result<()> {
        Self::update(&Self::path(), |history| {
            history.forget_target(folder);
            history.folders.retain(|p| p != folder);
        })
    }

    pub fn clear() -> Result<()> {
        Self::clear_at(&Self::path())
    }

    fn clear_at(path: &Path) -> Result<()> {
        write_config_atomically(path, |_| Ok(toml::to_string_pretty(&Self::default())?))
    }
}

#[derive(Default)]
pub struct Picker(Option<mpsc::Receiver<Option<PathBuf>>>);

impl Picker {
    pub fn active(&self) -> bool {
        self.0.is_some()
    }
    pub fn start(&mut self, ctx: &egui::Context, base: Option<PathBuf>, folder: bool) {
        if self.active() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.0 = Some(rx);
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        std::thread::spawn(move || {
            let mut picker = rfd::FileDialog::new();
            if let Some(dir) = base {
                picker = picker.set_directory(dir);
            }
            let picked = if folder {
                picker.pick_folder()
            } else {
                picker.pick_file()
            };
            let _ = tx.send(picked);
            ctx.request_repaint_of(viewport);
        });
    }
    pub fn take(&mut self) -> Option<PathBuf> {
        let rx = self.0.as_ref()?;
        match rx.try_recv() {
            Ok(value) => {
                self.0 = None;
                value
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.0 = None;
                None
            }
            Err(mpsc::TryRecvError::Empty) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn explicit_targets_override_chooser_and_restore() {
        for argv in [
            vec!["revide", "--resume"],
            vec!["revide", "-r", "."],
            vec!["revide", "example.txt"],
        ] {
            let args = Args::parse_from(argv);
            assert!(matches!(startup(&args, true, true), Startup::Explicit));
            assert!(matches!(startup(&args, false, true), Startup::Explicit));
        }
    }
    #[test]
    fn typed_paths_and_native_documents_agree_without_changing_cwd() {
        let root = tempfile::tempdir().unwrap();
        let name = "a folder with spaces";
        let dir = root.path().join(name);
        fs::create_dir(&dir).unwrap();
        let choice = Target::open(vec![resolve(name, Some(root.path())).unwrap()]).unwrap();
        assert_eq!(Path::new(&choice.root), dir);
        assert!(choice.files.is_empty());
        let file = dir.join("résumé.txt");
        assert!(Target::open(vec![file.clone()]).is_err());
        fs::write(&file, "test").unwrap();
        let choice = Target::open(vec![file.clone()]).unwrap();
        assert_eq!(Path::new(&choice.root), dir);
        assert_eq!(choice.files[0], file.to_str().unwrap());
        assert!(Target::open(vec![file, dir]).is_err());
    }
    #[test]
    fn mru_deduplicates_worktrees_and_never_reimports_explicitly_cleared_history() {
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("recent.toml");
        fs::write(&path, r#"folders = ["legacy"]"#).unwrap();
        assert!(Recents::read(&path)
            .unwrap()
            .unwrap()
            .last_workspace
            .is_none());
        for n in 0..(LIMIT + 1) {
            Recents::record_at(&path, parent.path().join(n.to_string())).unwrap();
        }
        let next = parent.path().join("2");
        Recents::record_at(&path, next.clone()).unwrap();
        let read = || {
            toml::from_str::<Recents>(&fs::read_to_string(&path).unwrap())
                .unwrap()
                .folders
        };
        assert_eq!(read().len(), LIMIT);
        assert_eq!(read()[0], next);
        assert_eq!(read().iter().filter(|p| **p == next).count(), 1);
        assert!(!read().contains(&parent.path().join("0")));
        Recents::clear_at(&path).unwrap();
        assert!(read().is_empty());
        assert!(Recents::read(&path)
            .unwrap()
            .unwrap()
            .last_workspace
            .is_none());
    }
}
