//! Ordinary quit and startup use the snapshot codec in a separate workspace store.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::Context as _;
use sha2::{Digest as _, Sha256};

use crate::private_storage::WorkspaceLock;

use super::{
    SavedSessionId, SessionBufferSnapshot, SessionSnapshot, SessionStore, SnapshotWriteDirectory,
    MAX_SESSION_SNAPSHOT_BYTES,
};

/// A working directory's last completed editor session, independent of crash recovery.
pub struct WorkspaceSession {
    root: PathBuf,
    workspace: PathBuf,
    owner: String,
    lock: Option<WorkspaceLock>,
    /// The saved session that this editor may replace.
    opened: Option<SavedSessionId>,
    /// Scratchpads of the saved session that a resumed editor didn't have open.
    unopened: Vec<SessionBufferSnapshot>,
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
            opened: None,
            unopened: Vec::new(),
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
        let mut snapshot = self.load_claimed()?;
        self.opened = Some(SavedSessionId::of(snapshot.as_ref()));
        if let Some(snapshot) = &mut snapshot {
            refresh_workspace_files(snapshot);
        }
        Ok(snapshot)
    }

    /// Claims the workspace for the editor that brings back `resumed`.
    ///
    /// Its quit replaces the saved session. If the lost editor didn't have that session
    /// open, nobody would miss the scratchpads in it until they are gone, so they stay.
    pub fn claim_for_resume(&mut self, resumed: &SessionSnapshot) -> anyhow::Result<()> {
        if !self.claim()? {
            return Ok(());
        }
        let saved = self.load_claimed()?;
        let id = SavedSessionId::of(saved.as_ref());
        if resumed.opened_session != Some(id) {
            self.unopened = saved
                .into_iter()
                .flat_map(|saved| saved.buffers)
                .filter(|saved| {
                    is_filled_scratchpad(saved)
                        && !resumed.buffers.iter().any(|buffer| {
                            is_filled_scratchpad(buffer) && buffer.contents == saved.contents
                        })
                })
                .collect();
        }
        // After another crash, the next resume has to look for them again.
        self.opened = self.unopened.is_empty().then_some(id);
        Ok(())
    }

    /// The saved session that this editor may replace, for its recovery snapshots.
    pub(crate) fn opened(&self) -> Option<SavedSessionId> {
        self.opened
    }

    fn load_claimed(&mut self) -> anyhow::Result<Option<SessionSnapshot>> {
        let loaded = self.store().and_then(|store| self.load(&store));
        if loaded.is_err() {
            // The editor still opens, but it cannot replace a workspace snapshot it could
            // not load.
            self.lock = None;
        }
        loaded
    }

    pub(crate) fn claim(&mut self) -> anyhow::Result<bool> {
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
        if self.owns_workspace() {
            add_scratchpads(&mut snapshot, self.unopened.iter().cloned())?;
        } else {
            // File-argument launches and parallel editors may contribute new
            // scratchpads, but must leave the saved workspace's layout intact.
            _lock =
                Self::try_lock(&store)?.context("another Red window is using this workspace")?;
            if let Some(mut existing) = self.load(&store)?.or_else(legacy_snapshot) {
                let scratchpads = snapshot.buffers.into_iter().filter(is_filled_scratchpad);
                add_scratchpads(&mut existing, scratchpads)?;
                // With its old time, two such sessions could look like the same one.
                existing.saved_at_ms = snapshot.saved_at_ms;
                snapshot = existing;
            }
        }
        store.write(&mut snapshot)
    }
}

fn is_filled_scratchpad(buffer: &SessionBufferSnapshot) -> bool {
    buffer.path.is_none()
        && buffer.directory.is_none()
        && (buffer.dirty || !matches!(buffer.contents.as_str(), "" | "\n"))
}

/// Adds buffers without changing the layout of `snapshot`.
fn add_scratchpads(
    snapshot: &mut SessionSnapshot,
    scratchpads: impl Iterator<Item = SessionBufferSnapshot>,
) -> anyhow::Result<()> {
    let mut last_index = snapshot.buffers.iter().map(|buffer| buffer.index).max();
    for mut buffer in scratchpads {
        buffer.index = match last_index {
            Some(index) => index.checked_add(1).context("too many saved buffers")?,
            None => 0,
        };
        last_index = Some(buffer.index);
        snapshot.buffers.push(buffer);
    }
    Ok(())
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
