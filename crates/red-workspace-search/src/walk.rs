//! A walk on one thread that reads nothing in the folders it doesn't go into.
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

use ignore::{DirEntry, Error, WalkBuilder, WalkState};

/// Entries that can wait for the reader of a walk.
const WAITING: usize = 256;

pub fn is_folder(entry: &DirEntry) -> bool {
    entry.file_type().is_some_and(|kind| kind.is_dir())
}

/// Everything that `keep` lets through. A folder that `enters` refuses is one entry,
/// without its files.
///
/// The parallel walk asks its filter before it reads the lists of a folder. The other one
/// reads them in any case. The parallel one also queues what its filter lets through, for
/// a whole folder at once. So the filter hands over everything but the folders to go into,
/// and waits when the reader does.
pub fn walk(
    mut builder: WalkBuilder,
    enters: impl Fn(&DirEntry) -> bool + Send + Sync + 'static,
    keep: impl Fn(&DirEntry) -> bool + Send + Sync + 'static,
) -> impl Iterator<Item = Result<DirEntry, Error>> {
    let (sender, entries) = mpsc::sync_channel(WAITING);
    let direct = sender.clone();
    let closed = AtomicBool::new(false);
    builder.threads(1).filter_entry(move |entry| {
        if closed.load(Ordering::Relaxed) || !keep(entry) {
            return false;
        }
        let goes_on = is_folder(entry) && enters(entry);
        if !goes_on && direct.send(Ok(entry.clone())).is_err() {
            closed.store(true, Ordering::Relaxed);
        }
        goes_on
    });
    thread::spawn(move || {
        builder.build_parallel().run(|| {
            let sender = sender.clone();
            Box::new(move |entry| match sender.send(entry) {
                Ok(()) => WalkState::Continue,
                Err(_) => WalkState::Quit,
            })
        });
    });
    entries.into_iter()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, atomic::AtomicUsize};

    #[test]
    fn a_large_folder_waits_for_its_reader() {
        let folder = tempfile::tempdir().unwrap();
        let files = 3 * WAITING;
        for number in 0..files {
            std::fs::write(folder.path().join(number.to_string()), "").unwrap();
        }
        let seen = Arc::new(AtomicUsize::new(0));
        let count = seen.clone();
        let keep = move |_: &DirEntry| {
            count.fetch_add(1, Ordering::Relaxed);
            true
        };
        let mut entries = walk(WalkBuilder::new(folder.path()), |_| true, keep);
        assert_eq!(entries.next().unwrap().unwrap().path(), folder.path());
        assert!(entries.next().unwrap().unwrap().path().is_file());
        // Two are read, the others wait, and one more waits for a place.
        assert!(seen.load(Ordering::Relaxed) <= WAITING + 2);
        assert_eq!(entries.count(), files - 1);
        assert_eq!(seen.load(Ordering::Relaxed), files);
    }
}
