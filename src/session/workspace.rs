//! Ordinary quit and startup use the snapshot codec in a separate workspace store.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::Context as _;
use sha2::{Digest as _, Sha256};

use crate::private_storage::WorkspaceLock;

use super::{SessionSnapshot, SessionStore, SnapshotWriteDirectory, MAX_SESSION_SNAPSHOT_BYTES};

/// A working directory's last completed editor session, independent of crash recovery.
pub struct WorkspaceSession {
    root: PathBuf,
    workspace: PathBuf,
    owner: String,
    lock: Option<WorkspaceLock>,
}

impl WorkspaceSession {
    fn owner_for(workspace: &Path) -> String {
        format!(
            "{:x}",
            Sha256::digest(workspace.as_os_str().as_encoded_bytes())
        )
    }

    /// Creates a handle for a canonical working directory without reading its saved session.
    pub fn new(config_dir: &Path, workspace: PathBuf) -> Self {
        let owner = Self::owner_for(&workspace);
        let root = config_dir
            .canonicalize()
            .unwrap_or_else(|_| config_dir.to_path_buf())
            .join("workspace-sessions");
        Self {
            root,
            workspace,
            owner,
            lock: None,
        }
    }

    /// Seed a launcher's history from completed workspaces, newest first.
    /// Read only the path, without claiming a workspace or restoring buffers.
    pub fn recent(config_dir: &Path, limit: usize) -> Vec<PathBuf> {
        let Ok(config_dir) = config_dir.canonicalize() else {
            return vec![];
        };
        let root = config_dir.join("workspace-sessions");
        let Ok(entries) = fs::read_dir(&root) else {
            return vec![];
        };
        let mut records: Vec<_> = entries
            .flatten()
            .filter_map(|entry| {
                if !entry.file_type().ok()?.is_dir() {
                    return None;
                }
                let owner = entry.file_name().into_string().ok()?;
                let store = SessionStore::for_owner(&root, &owner).ok()?;
                let path = store.latest_path();
                let metadata = path.symlink_metadata().ok()?;
                if !metadata.is_file() {
                    return None;
                }
                Some((metadata.modified().ok()?, owner, path))
            })
            .collect();
        records.sort_unstable_by_key(|(time, ..)| std::cmp::Reverse(*time));
        records
            .into_iter()
            .filter_map(|(_, owner, file)| {
                let path = super::generation::workspace_path(super::open_snapshot(&file).ok()?)?;
                (path.is_absolute() && Self::owner_for(&path) == owner && path.is_dir())
                    .then_some(path)
            })
            .take(limit)
            .collect()
    }

    /// Claims the workspace for an argument-free launch and loads its last completed session.
    /// A second editor starts independently while the workspace is claimed.
    pub fn claim_and_load(&mut self) -> anyhow::Result<Option<SessionSnapshot>> {
        if !self.claim()? {
            return Ok(None);
        }
        let mut snapshot = match self.store().and_then(|store| self.load(&store)) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                // A legacy fallback may still open the editor, but it cannot
                // replace a workspace snapshot it could not load.
                self.lock = None;
                return Err(error);
            }
        };
        if let Some(snapshot) = &mut snapshot {
            refresh_workspace_files(snapshot);
        }
        Ok(snapshot)
    }

    /// Claims the workspace without loading its saved view, for an explicit recovery.
    pub fn claim(&mut self) -> anyhow::Result<bool> {
        if self.lock.is_none() {
            self.lock = Self::try_lock(&self.store()?)?;
        }
        Ok(self.owns_workspace())
    }

    pub(crate) fn owns_workspace(&self) -> bool {
        self.lock.is_some()
    }

    pub(crate) fn workspace(&self) -> &Path {
        &self.workspace
    }

    fn store(&self) -> anyhow::Result<SessionStore> {
        SessionStore::for_owner(&self.root, &self.owner)
    }

    fn load(&self, store: &SessionStore) -> anyhow::Result<Option<SessionSnapshot>> {
        let snapshot = store.load_optional()?;
        if let Some(snapshot) = &snapshot {
            anyhow::ensure!(
                snapshot.cwd == self.workspace.to_string_lossy(),
                "workspace snapshot belongs to a different directory"
            );
        }
        Ok(snapshot)
    }

    fn try_lock(store: &SessionStore) -> anyhow::Result<Option<WorkspaceLock>> {
        let _directory = SnapshotWriteDirectory::open(store)?;
        Ok(WorkspaceLock::try_acquire(
            &store.directory.join("workspace.lock"),
        )?)
    }

    pub(crate) fn save(
        &self,
        mut snapshot: SessionSnapshot,
        legacy_snapshot: impl FnOnce() -> Option<SessionSnapshot>,
    ) -> anyhow::Result<()> {
        let store = self.store()?;
        let _lock;
        if !self.owns_workspace() {
            // File-argument launches and parallel editors may contribute new
            // scratchpads, but must leave the saved workspace's layout intact.
            _lock =
                Self::try_lock(&store)?.context("another Red window is using this workspace")?;
            if let Some(mut existing) = self.load(&store)?.or_else(legacy_snapshot) {
                let mut last_index = existing.buffers.iter().map(|buffer| buffer.index).max();
                for mut buffer in snapshot.buffers.into_iter().filter(|buffer| {
                    buffer.path.is_none()
                        && buffer.directory.is_none()
                        && (buffer.dirty || !matches!(buffer.contents.as_str(), "" | "\n"))
                }) {
                    buffer.index = match last_index {
                        Some(index) => index.checked_add(1).context("too many saved buffers")?,
                        None => 0,
                    };
                    last_index = Some(buffer.index);
                    existing.buffers.push(buffer);
                }
                snapshot = existing;
            }
        }
        store.write(&mut snapshot)
    }
}

/// Reopens named files from disk and retains their undo trees only when the
/// saved text still matches. Unavailable files are skipped, as in legacy restore.
fn refresh_workspace_files(snapshot: &mut SessionSnapshot) {
    snapshot.buffers.retain_mut(|buffer| {
        let Some(path) = &buffer.path else {
            return true;
        };
        match read_workspace_file(Path::new(path)) {
            Ok(contents) => {
                if buffer.dirty || buffer.contents != contents {
                    buffer.undo_history = Default::default();
                    buffer.revision = 0;
                }
                buffer.contents = contents;
                buffer.saved_contents = None;
                buffer.dirty = false;
                true
            }
            Err(error) => {
                crate::log!("Workspace restore skipped {path}: {error}");
                false
            }
        }
    });
}

fn read_workspace_file(path: &Path) -> anyhow::Result<String> {
    let file = super::open_session_disk_file(path)?.context("file does not exist")?;

    let metadata = file.metadata()?;
    anyhow::ensure!(metadata.is_file(), "workspace file must be a regular file");
    crate::file_io::read_bounded_text(file, metadata.len(), MAX_SESSION_SNAPSHOT_BYTES)?
        .context("file exceeds the session restore size limit")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn releasing_workspace_lock_does_not_wait_for_duplicate_descriptor() {
        let config = tempfile::tempdir().unwrap();
        let workspace = config.path().canonicalize().unwrap();
        let mut primary = WorkspaceSession::new(config.path(), workspace.clone());
        assert!(primary.claim().unwrap());
        let duplicate = primary.lock.as_ref().unwrap().duplicate_descriptor();

        let mut secondary = WorkspaceSession::new(config.path(), workspace);
        assert!(!secondary.claim().unwrap());
        drop(primary);
        assert!(secondary.claim().unwrap());
        drop(duplicate);
    }
}

#[cfg(test)]
mod recent_tests {
    use super::*;

    #[test]
    fn seeds_only_known_workspaces_without_claiming_or_reading_buffers() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().canonicalize().unwrap();
        let mut session = WorkspaceSession::new(&folder, folder.clone());
        let snapshot = session.store().unwrap().latest_path();
        fs::create_dir_all(snapshot.parent().unwrap()).unwrap();
        // Only the prefix is needed. A partial buffer payload is never restored here.
        fs::write(
            &snapshot,
            format!(
                r#"{{"version":2,"generation":3,"cwd":{},"buffers":["#,
                serde_json::to_string(&folder).unwrap()
            ),
        )
        .unwrap();
        assert!(WorkspaceSession::recent(&folder, 0).is_empty());
        assert_eq!(
            WorkspaceSession::recent(&folder, 5),
            std::slice::from_ref(&folder)
        );
        assert!(session.claim().unwrap());
        let other = folder.join("unrelated");
        fs::create_dir(&other).unwrap();
        fs::write(
            &snapshot,
            serde_json::json!({"version":2,"cwd":other}).to_string(),
        )
        .unwrap();
        assert!(WorkspaceSession::recent(&folder, 5).is_empty());
    }
}
