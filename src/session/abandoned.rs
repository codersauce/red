//! Finds text that an editor left behind when it ended without the user's quit.

use std::{fs, path::Path};

use super::{
    generation, read_current_session_disk_contents, Creation, SessionBufferSnapshot, SessionStore,
    SnapshotWriteDirectory, EDITOR_LOCK,
};
use crate::private_storage::WorkspaceLock;

/// Whether `red --resume` can bring back text of an editor that did not end by a quit.
///
/// Reads the snapshots of such editors only, so the many finished sessions cost no time.
/// Older versions of Red leave no mark, so their sessions don't count.
pub(super) fn has_unsaved_work(root: &Path) -> bool {
    let Ok(sessions) = fs::read_dir(root) else {
        return false;
    };
    sessions
        .flatten()
        .filter_map(|session| session.file_name().into_string().ok())
        .filter_map(|owner| SessionStore::for_owner(root, &owner).ok())
        .any(|store| store.is_marked_open() && left_unsaved_work(&store).unwrap_or(false))
}

fn left_unsaved_work(store: &SessionStore) -> anyhow::Result<bool> {
    let directory = SnapshotWriteDirectory::open(store)?;
    // An editor that still runs holds this claim. Give it back before reading a large
    // snapshot, or a `red --resume` would find the session in use.
    if WorkspaceLock::try_claim(directory.create(EDITOR_LOCK, Creation::Lock)?)?.is_none() {
        return Ok(false);
    }
    let latest = generation::select(generation::Access::Recover, |name| {
        directory.open_file(name)
    })?;
    Ok(latest.is_some_and(|latest| latest.snapshot.buffers.iter().any(is_missing_on_disk)))
}

/// The last snapshot can be older than the last save.
fn is_missing_on_disk(buffer: &SessionBufferSnapshot) -> bool {
    let on_disk = || {
        let path = Path::new(buffer.path.as_deref()?);
        read_current_session_disk_contents(path).ok()?
    };
    buffer.dirty && on_disk().as_ref() != Some(&buffer.contents)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{tests::snapshot, SessionSnapshot};

    fn root() -> (tempfile::TempDir, std::path::PathBuf) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap().join("sessions");
        (directory, root)
    }

    fn editor(root: &Path, mut snapshot: SessionSnapshot) -> SessionStore {
        let store = SessionStore::for_new_editor(root).unwrap();
        store.write(&mut snapshot).unwrap();
        store
    }

    #[test]
    fn only_an_editor_that_did_not_quit_leaves_work() {
        let (_directory, root) = root();
        assert!(!has_unsaved_work(&root), "there is no session yet");

        let running = editor(&root, snapshot("text\n"));
        assert!(!has_unsaved_work(&root), "the editor still runs");
        drop(running);
        assert!(has_unsaved_work(&root), "the editor is gone");

        let (resumed, mut work) = SessionStore::resume_for_editor(&root).unwrap();
        assert!(!has_unsaved_work(&root), "the work is open again");
        resumed.write(&mut work).unwrap();
        // `:q!` also leaves a snapshot with unsaved text.
        resumed.mark_ended();
        drop(resumed);
        assert!(!has_unsaved_work(&root), "the user has discarded it");
    }

    #[test]
    fn saved_text_and_sessions_of_older_versions_do_not_count() {
        let (directory, root) = root();
        let mut clean = snapshot("text\n");
        clean.buffers[0].dirty = false;
        drop(editor(&root, clean));
        assert!(!has_unsaved_work(&root), "nothing was unsaved");

        let path = directory.path().canonicalize().unwrap().join("a.txt");
        fs::write(&path, "text\n").unwrap();
        let mut saved = snapshot("text\n");
        saved.buffers[0].path = Some(path.to_string_lossy().into_owned());
        drop(editor(&root, saved));
        assert!(!has_unsaved_work(&root), "the file has the same text");
        fs::write(&path, "older\n").unwrap();
        assert!(has_unsaved_work(&root));

        for session in fs::read_dir(&root).unwrap() {
            fs::write(session.unwrap().path().join(EDITOR_LOCK), "").unwrap();
        }
        assert!(!has_unsaved_work(&root), "nothing shows how it ended");
    }

    #[test]
    fn resume_prefers_a_crash_to_text_that_was_discarded_later() {
        let (_directory, root) = root();
        drop(editor(&root, snapshot("lost\n")));
        let mut later = snapshot("discarded\n");
        later.saved_at_ms = 2;
        editor(&root, later).mark_ended();

        let (_, first) = SessionStore::resume_for_editor(&root).unwrap();
        assert_eq!(first.buffers[0].contents, "lost\n");
    }
}
