//! One automatic decision per open buffer. Keep it independent of forced
//! syntax, the current viewport, and the theme of the rendering surface.

use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, OnceLock,
    },
};

use red_filetype::{Detection, Input, LocalFiles};

use crate::{
    buffer::{Buffer, BufferId},
    highlighter::LanguageRegistry,
};

pub(crate) fn detector(options: &red_filetype::Options) -> Result<red_filetype::Detector, String> {
    red_filetype::Detector::with_callbacks(options, crate::plugin::compile_filetype_callback)
}

#[derive(Debug, Default)]
pub(crate) struct Filetypes {
    entries: RefCell<HashMap<BufferId, Arc<Entry>>>,
    ready: Arc<AtomicBool>,
}

#[derive(Debug)]
struct Entry {
    revision: u64,
    name: Option<String>,
    initial: Arc<Detection>,
    completed: OnceLock<Arc<Detection>>,
}

impl Filetypes {
    pub(crate) fn get(&self, buffer: &Buffer, registry: &Arc<LanguageRegistry>) -> Arc<Detection> {
        let name = buffer
            .file
            .as_deref()
            .or_else(|| buffer.is_read_only().then(|| buffer.name()));
        let mut entries = self.entries.borrow_mut();
        if let Some(entry) = entries.get(&buffer.id()) {
            if entry.revision == buffer.revision() && entry.name.as_deref() == name {
                return Arc::clone(entry.completed.get().unwrap_or(&entry.initial));
            }
        }
        let text = buffer.contents_snapshot();
        let result = Arc::new(
            registry
                .detector
                .resolve(name, text.slice(..), Input::Foreground),
        );
        let entry = Arc::new(Entry {
            revision: buffer.revision(),
            name: name.map(str::to_owned),
            initial: Arc::clone(&result),
            completed: OnceLock::new(),
        });
        if result.pending {
            // The cache is the only strong owner. A rename, reload or edit
            // discards queued work and prevents stale results from publishing.
            let slot = Arc::downgrade(&entry);
            let ready = Arc::clone(&self.ready);
            let registry = Arc::clone(registry);
            let name = entry.name.clone();
            let local = buffer.file.is_some();
            rayon::spawn(move || {
                if slot.strong_count() == 0 {
                    return;
                }
                let input = if local {
                    Input::Local(&LocalFiles)
                } else {
                    Input::Background
                };
                let finished = registry
                    .detector
                    .resolve(name.as_deref(), text.slice(..), input);
                if let Some(entry) = slot.upgrade() {
                    let _ = entry.completed.set(Arc::new(finished));
                    ready.store(true, Ordering::Release);
                }
            });
        }
        entries.insert(buffer.id(), entry);
        result
    }

    pub(crate) fn forget(&self, id: BufferId) {
        self.entries.borrow_mut().remove(&id);
    }

    pub(crate) fn take_ready(&self) -> bool {
        self.ready.swap(false, Ordering::AcqRel)
    }
}
