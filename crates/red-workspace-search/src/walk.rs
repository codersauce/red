//! A walk on one thread that reads nothing in the folders it doesn't go into.
use std::{sync::mpsc, thread};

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
/// reads them in any case.
pub fn walk(
    mut builder: WalkBuilder,
    enters: impl Fn(&DirEntry) -> bool + Send + Sync + 'static,
    keep: impl Fn(&DirEntry) -> bool + Send + Sync + 'static,
) -> impl Iterator<Item = Result<DirEntry, Error>> {
    let (sender, entries) = mpsc::sync_channel(WAITING);
    let closed = sender.clone();
    builder.threads(1).filter_entry(move |entry| {
        if !keep(entry) {
            false
        } else if is_folder(entry) && !enters(entry) {
            // Without a reader, the walk ends at the next entry.
            let _ = closed.send(Ok(entry.clone()));
            false
        } else {
            true
        }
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
