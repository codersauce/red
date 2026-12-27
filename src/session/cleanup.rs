//! Deletes the recovery folders of editors that ended with nothing to recover.

use std::{
    fs, io,
    path::Path,
    sync::mpsc,
    time::{Duration, SystemTime},
};

use super::{
    generation, has_unsaved_work, Creation, SessionStore, SnapshotWriteDirectory, EDITOR_LOCK,
    LATEST, PREVIOUS,
};
use crate::private_storage::WorkspaceLock;

const SNAPSHOT_LOCK: &str = ".snapshot.lock";
/// Finished sessions that stay, newest first.
const KEEP: usize = 20;
/// Red before 0.17 didn't claim its folder, so nothing shows whether such an
/// editor still runs. Its folder has to be untouched for this long.
const UNCLAIMED_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Looks through the recovery folders in the background and deletes old ones. The receiver
/// gets a message if an editor crashed and left text that can be resumed.
pub(crate) fn start(root: std::path::PathBuf) -> mpsc::Receiver<()> {
    let (found, unsaved_work) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("session-cleanup".into())
        .spawn(move || {
            if super::abandoned::has_unsaved_work(&root) {
                // Nobody waits for this if the editor was started to resume.
                _ = found.send(());
            }
            if let Err(error) = delete_old(&root, KEEP, SystemTime::now()) {
                crate::log!("Could not delete old session folders: {error}");
            }
        });
    if let Err(error) = spawned {
        crate::log!("Could not start the session cleanup: {error}");
    }
    unsaved_work
}

/// A folder is deleted only if all of this holds:
/// - Red named it for an ordinary editor, so it isn't a detached session.
/// - `keep` other folders were written later.
/// - It holds nothing but the files Red leaves there after a clean end.
/// - No editor has claimed it.
/// - Its latest snapshot can be read and has no unsaved work.
pub(super) fn delete_old(root: &Path, keep: usize, now: SystemTime) -> io::Result<usize> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    };
    let mut sessions: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let owner = entry.file_name().into_string().ok()?;
            uuid::Uuid::try_parse(owner.strip_prefix("editor-")?).ok()?;
            if !entry.file_type().ok()?.is_dir() {
                return None;
            }
            let latest = entry.path().join(LATEST).symlink_metadata().ok()?;
            Some((latest.modified().ok()?, owner))
        })
        .collect();
    sessions.sort_unstable_by(|a, b| b.cmp(a));
    let mut deleted = 0;
    for (written, owner) in sessions.into_iter().skip(keep) {
        match delete_if_finished(root, &owner, written, now) {
            Ok(true) => deleted += 1,
            Ok(false) => {}
            Err(error) => crate::log!("Kept the session folder {owner}: {error}"),
        }
    }
    Ok(deleted)
}

fn delete_if_finished(
    root: &Path,
    owner: &str,
    written: SystemTime,
    now: SystemTime,
) -> anyhow::Result<bool> {
    let store = SessionStore::for_owner(root, owner)?;
    let mut claimed_before = false;
    for entry in fs::read_dir(&store.directory)? {
        match entry?.file_name().to_str() {
            Some(EDITOR_LOCK) => claimed_before = true,
            Some(LATEST | PREVIOUS | SNAPSHOT_LOCK) => {}
            // An interrupted write can hold newer text than the snapshots.
            _ => return Ok(false),
        }
    }
    let age = now.duration_since(written).unwrap_or_default();
    if !claimed_before && age < UNCLAIMED_AGE {
        return Ok(false);
    }

    let directory = SnapshotWriteDirectory::open(&store)?;
    let Some(_editor) = WorkspaceLock::try_claim(directory.create(EDITOR_LOCK, Creation::Lock)?)?
    else {
        return Ok(false);
    };
    let Some(_snapshot) =
        WorkspaceLock::try_claim(directory.create(SNAPSHOT_LOCK, Creation::Lock)?)?
    else {
        return Ok(false);
    };
    // Read it under the claims, since its editor may have written once more.
    let latest = generation::read(directory.open_file(LATEST)?)?;
    if has_unsaved_work(&latest) {
        return Ok(false);
    }
    // The latest snapshot goes last, so an interrupted deletion never leaves
    // an older one with work that has been saved since.
    for name in [PREVIOUS, LATEST] {
        directory.remove_if_exists(name)?;
    }
    // Windows can't delete a file that is still locked. Without its snapshots,
    // nobody can resume the session any more, so the claims can go first.
    drop((_snapshot, _editor));
    for name in [SNAPSHOT_LOCK, EDITOR_LOCK] {
        directory.remove_if_exists(name)?;
    }
    drop(directory);
    // This removes only an empty folder.
    fs::remove_dir(&store.directory)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::tests::snapshot;

    const DAY: Duration = Duration::from_secs(24 * 60 * 60);

    struct Sessions {
        _directory: tempfile::TempDir,
        root: std::path::PathBuf,
        now: SystemTime,
    }

    impl Sessions {
        fn new() -> Self {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path().canonicalize().unwrap().join("sessions");
            Self {
                _directory: directory,
                root,
                now: SystemTime::now(),
            }
        }

        /// Writes a session that ended `days` ago and returns its name.
        fn add(&self, days: u32, dirty: bool) -> String {
            let owner = format!("editor-{}", uuid::Uuid::new_v4());
            self.write(&owner, days, dirty);
            owner
        }

        fn write(&self, owner: &str, days: u32, dirty: bool) {
            let store = SessionStore::for_owner(&self.root, owner)
                .unwrap()
                .for_editor();
            // The first generation always has unsaved work, as after an edit.
            for dirty in [true, dirty] {
                let mut snapshot = snapshot("text\n");
                snapshot.buffers[0].dirty = dirty;
                store.write(&mut snapshot).unwrap();
            }
            fs::File::options()
                .write(true)
                .open(store.latest_path())
                .unwrap()
                .set_modified(self.now - DAY * days)
                .unwrap();
        }

        fn delete_old(&self, keep: usize) -> usize {
            delete_old(&self.root, keep, self.now).unwrap()
        }

        fn has(&self, owner: &str) -> bool {
            self.root.join(owner).exists()
        }
    }

    #[test]
    fn only_the_newest_finished_sessions_stay() {
        let sessions = Sessions::new();
        let names: Vec<_> = (0..5).map(|days| sessions.add(days, false)).collect();
        assert_eq!(sessions.delete_old(3), 2);
        let left: Vec<_> = names.iter().map(|name| sessions.has(name)).collect();
        assert_eq!(left, [true, true, true, false, false]);
        assert_eq!(sessions.delete_old(3), 0);
    }

    #[test]
    fn a_session_with_unsaved_work_stays() {
        let sessions = Sessions::new();
        let unsaved = sessions.add(90, true);
        assert_eq!(sessions.delete_old(0), 0);
        let store = SessionStore::for_owner(&sessions.root, &unsaved).unwrap();
        assert!(has_unsaved_work(&store.load().unwrap()));
    }

    #[test]
    fn a_session_in_use_stays_until_it_ends() {
        let sessions = Sessions::new();
        let open = sessions.add(90, false);
        let store = SessionStore::for_owner(&sessions.root, &open)
            .unwrap()
            .for_editor();
        let directory = SnapshotWriteDirectory::open(&store).unwrap();
        assert!(store.claim_for_editor(&directory).unwrap());
        assert_eq!(sessions.delete_old(0), 0);
        assert!(store.load().is_ok());

        // Windows doesn't remove a folder that is still open.
        drop((store, directory));
        assert_eq!(sessions.delete_old(0), 1);
        assert!(!sessions.has(&open));
    }

    #[test]
    fn folders_that_are_not_clearly_finished_editors_stay() {
        let sessions = Sessions::new();
        for name in ["detached-work", "editor-notes", "mine"] {
            sessions.write(name, 90, false);
        }
        let damaged = sessions.add(90, false);
        fs::write(sessions.root.join(&damaged).join(LATEST), "{").unwrap();
        let interrupted = sessions.add(90, false);
        fs::write(
            sessions.root.join(&interrupted).join("snapshot-1-1.tmp"),
            "",
        )
        .unwrap();
        fs::write(sessions.root.join(LATEST), "{}").unwrap();
        assert_eq!(sessions.delete_old(0), 0);
        for name in [
            "detached-work",
            "editor-notes",
            "mine",
            &damaged,
            &interrupted,
            LATEST,
        ] {
            assert!(sessions.has(name), "{name}");
        }
    }

    #[test]
    fn a_folder_from_before_claims_stays_for_a_month() {
        let sessions = Sessions::new();
        let [recent, old] = [29, 31].map(|days| sessions.add(days, false));
        for name in [&recent, &old] {
            fs::remove_file(sessions.root.join(name).join(EDITOR_LOCK)).unwrap();
        }
        assert_eq!(sessions.delete_old(0), 1);
        assert!(sessions.has(&recent));
        assert!(!sessions.has(&old));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_another_folder_is_left_alone() {
        let sessions = Sessions::new();
        let real = sessions.add(90, false);
        let elsewhere = sessions.root.with_file_name("elsewhere");
        fs::rename(sessions.root.join(&real), &elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, sessions.root.join(&real)).unwrap();
        assert_eq!(sessions.delete_old(0), 0);
        assert!(elsewhere.join(LATEST).exists());
    }
}
