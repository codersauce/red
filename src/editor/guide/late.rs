//! Results that come after their step: from a language server, a save or a search
//! through the project. The steps behind it wait.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use super::{
    commands::{Outcome, FORMAT},
    motion::Look,
    undo::latest_change,
};
use crate::{
    buffer::BufferId,
    editor::{save::FORMAT_LABEL, Editor},
    explore::{files_defining, repo_root},
    guide::reach::Command,
    ui::guide_light::Tone,
    undo::EditOrigin,
    window::WindowId,
};

/// How long a language server may take to answer, or a menu to open.
pub(super) const LATE: Duration = Duration::from_secs(4);
/// How long a search through the project may take.
pub(super) const SEARCH: Duration = Duration::from_secs(10);

/// A look through the project for a definition, outside of the editor's loop.
pub(super) struct Search {
    place: String,
    until: Instant,
    /// Ends it early.
    stop: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<FoundFiles>,
    found: Option<FoundFiles>,
}

/// The files of a project that have a definition.
#[derive(Default)]
pub(super) struct FoundFiles {
    pub(super) root: PathBuf,
    pub(super) paths: Vec<PathBuf>,
    /// The time was over before it had seen everything.
    pub(super) cut_short: bool,
}

impl Drop for Search {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// A command whose result comes from a language server or another program.
pub(super) struct Late {
    pub(super) until: Instant,
    window: WindowId,
    buffer: BufferId,
    fact: usize,
    awaits: Awaited,
    /// The revision and the newest change of each file from before the result.
    texts: HashMap<BufferId, (u64, Option<String>)>,
    look: Look,
}

/// What has to come. Someone else can change the same file in the meantime, and that is
/// not the result.
enum Awaited {
    /// A jump, away from this place in the window.
    Jump(Option<Shown>),
    /// Formatting that finds nothing to change has done its work too. This is the message
    /// from before, since a new one says that it failed.
    Format(Option<String>),
    /// The files that have to be on disk afterwards. They can be formatted first.
    Save(Vec<BufferId>),
}

/// The line and column of the cursor in a window, and the buffer there.
type Shown = (usize, usize, Option<BufferId>);

/// An edit that the awaited request brought, as places in the undo history.
pub(super) struct LateEdit {
    pub(super) buffer: BufferId,
    pub(super) before: Option<String>,
    pub(super) after: Option<String>,
}

impl Editor {
    /// What a search through the project found for a place. If there was none yet, it
    /// starts now, near a file.
    pub(super) fn search_project(
        &mut self,
        place: &str,
        name: &str,
        near: usize,
    ) -> anyhow::Result<Option<FoundFiles>> {
        let near = self.buffer_manager.get(near);
        let near = near.and_then(|file| std::path::absolute(file.path()?).ok());
        let here = std::env::current_dir()?;
        let near = near.unwrap_or_else(|| here.join("-"));
        let search = self.guide.search.take();
        if let Some(mut search) = search.filter(|search| search.place == place) {
            if let Some(found) = search.found.take() {
                return Ok(Some(FoundFiles {
                    cut_short: search.stop.load(Ordering::Relaxed),
                    ..found
                }));
            }
        }
        let registry = self.highlighter.registry().as_ref().clone();
        let wanted = name.to_string();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let task = tokio::task::spawn_blocking(move || {
            let root = near.parent().and_then(repo_root).unwrap_or(here);
            FoundFiles {
                paths: files_defining(&root, &near, &registry, &wanted, &stopped),
                root,
                cut_short: false,
            }
        });
        self.guide.search = Some(Search {
            place: place.to_string(),
            until: Instant::now() + SEARCH,
            stop,
            task,
            found: None,
        });
        Ok(None)
    }

    /// Waits for a search. Returns whether it is still going on.
    pub(super) async fn look_for_search_result(&mut self) -> bool {
        let Some(search) = self.guide.search.as_mut().filter(|s| s.found.is_none()) else {
            return false;
        };
        if !search.task.is_finished() {
            if search.until <= Instant::now() {
                // It ends soon, with what it has.
                search.stop.store(true, Ordering::Relaxed);
            }
            return true;
        }
        let found = (&mut search.task).await;
        search.found = Some(found.unwrap_or_default());
        self.guide.dirty = true;
        false
    }

    /// Goes on when the result of a step has come. Its fact is the next one.
    pub(super) fn wait_for_result(&mut self, command: &Command, outcome: &Outcome) {
        let files = self.buffer_manager.iter();
        self.guide.late = Some(Late {
            until: Instant::now() + LATE,
            window: outcome.window,
            buffer: outcome.file,
            fact: self.guide.layer.exchange.facts.len(),
            awaits: match &outcome.saves {
                Some(files) => Awaited::Save(files.clone()),
                None if command.id == FORMAT => Awaited::Format(self.last_error.clone()),
                None => Awaited::Jump(self.shown_in(outcome.window)),
            },
            texts: files
                .map(|file| (file.id(), (file.revision(), latest_change(file))))
                .collect(),
            look: self.guide_look(),
        });
    }

    /// The user went on in the editor, so a change from now on can be theirs.
    pub(super) fn give_up_late_result(&mut self) {
        let Some(late) = self.guide.late.take() else {
            return;
        };
        self.guide.request.so_far.broken = true;
        if let Some(fact) = self.guide.layer.exchange.facts.get_mut(late.fact) {
            fact.text = format!("{}: not done yet when you went on", fact.text);
        }
    }

    /// Finishes a command whose result arrives after it ran.
    pub(super) fn look_for_late_result(&mut self) {
        let Some(mut late) = self.guide.late.take() else {
            return;
        };
        let edits = self.edits_that_came(&late);
        let formatted = !edits.is_empty();
        let (over, worked) = match &mut late.awaits {
            Awaited::Jump(from) => {
                let now = self.shown_in(late.window);
                let over = self.pending_definition_requests.is_empty();
                let moved = now != *from;
                // Without an answer yet, someone else moved it.
                *from = now;
                (over, over && moved)
            }
            Awaited::Format(message) => {
                let over = !self.is_formatting(late.buffer);
                (over, over && (formatted || *message == self.last_error))
            }
            Awaited::Save(files) => {
                let over = !self.save_is_pending(files);
                // Formatting changes the text before the file is written, and that can fail.
                (over, over && !self.has_unsaved(files))
            }
        };
        let jumped = worked && matches!(late.awaits, Awaited::Jump(_));
        self.note_late_places(&late, &edits, jumped);
        if !over && late.until > Instant::now() {
            // What is different without the result was someone else's doing.
            self.check_places();
            self.guide.late = Some(late);
            return;
        }
        self.guide.dirty = true;
        if jumped || formatted {
            self.note_guide_change(late.window, edits);
            self.light_up_changes(&late.look, None, Tone::Ember);
        }
        self.finish_late_fact(&late, worked, formatted);
    }

    /// Says what came of it.
    fn finish_late_fact(&mut self, late: &Late, worked: bool, formatted: bool) {
        let name = self.guide_window_name(late.window);
        let line = self.shown_in(late.window).map_or(0, |shown| shown.0 + 1);
        let message = self.message_after_command().map(|(_, text)| text);
        self.guide.request.so_far.broken |= !worked;
        let Some(fact) = self.guide.layer.exchange.facts.get_mut(late.fact) else {
            return;
        };
        fact.done = worked;
        if !worked {
            let why = message.unwrap_or_else(|| match late.awaits {
                Awaited::Save(_) => "not saved yet".into(),
                _ => "nothing changed".into(),
            });
            fact.told = Some(fact.text.clone());
            fact.text = format!("{}: {why}", fact.text);
            return;
        }
        match late.awaits {
            Awaited::Save(_) => {}
            Awaited::Format(_) if !formatted => {
                fact.text = format!("{}: nothing to change", fact.text);
            }
            _ => fact.text = format!("{}, line {line} of {name}", fact.text),
        }
    }

    /// The edits of the awaited request. A server's answer counts only for the text that
    /// it was asked about, so they come directly after that in the undo history.
    fn edits_that_came(&self, late: &Late) -> Vec<LateEdit> {
        let files = match &late.awaits {
            Awaited::Jump(_) => &[],
            Awaited::Format(_) => std::slice::from_ref(&late.buffer),
            Awaited::Save(files) => files.as_slice(),
        };
        let edit = |id: &BufferId| {
            let file = self.buffer_manager.iter().find(|file| file.id() == *id)?;
            let (_, before) = late.texts.get(id)?;
            let change = file.undo_history.first_change_since(before.as_deref())?;
            let came =
                matches!(change.origin, EditOrigin::Lsp { .. }) && change.label == FORMAT_LABEL;
            came.then(|| LateEdit {
                buffer: *id,
                before: before.clone(),
                after: Some(change.id.clone()),
            })
        };
        files.iter().filter_map(edit).collect()
    }

    /// A result came late. The places that it left are certain, unless someone else
    /// changed the text too.
    fn note_late_places(&mut self, late: &Late, edits: &[LateEdit], jumped: bool) {
        let now = self.text_places();
        let edited = |id| edits.iter().find(|edit| edit.buffer == id);
        let only_ours = |id| {
            let file = self.buffer_manager.iter().find(|file| file.id() == id);
            file.is_some_and(|file| match (edited(id), late.texts.get(&id)) {
                (Some(edit), _) => latest_change(file) == edit.after,
                (None, Some((revision, _))) => file.revision() == *revision,
                // The jump opened it.
                (None, None) => true,
            })
        };
        let mut places = std::mem::take(&mut self.guide.places.cursors);
        for (window, place) in &mut places {
            let new = now.get(window).copied().flatten();
            let ours = new.is_some_and(|(id, ..)| {
                (edited(id).is_some() || (jumped && *window == late.window)) && only_ours(id)
            });
            if place.is_some() && ours {
                *place = new;
            }
        }
        self.guide.places.cursors = places;
    }

    /// Whether a save still waits for a language server to format the text.
    pub(super) fn save_is_pending(&self, files: &[BufferId]) -> bool {
        files.iter().any(|id| self.has_pending_format_save(*id))
    }

    /// Whether a language server still has to answer a request to format a file.
    pub(super) fn is_formatting(&self, file: BufferId) -> bool {
        let mut pending = self.pending_lsp_edit_requests.values();
        pending.any(|edit| edit.buffer_id == file && edit.save.is_none())
    }

    pub(super) fn has_unsaved(&self, files: &[BufferId]) -> bool {
        self.buffer_manager
            .iter()
            .any(|file| files.contains(&file.id()) && file.is_dirty())
    }

    fn shown_in(&self, window: WindowId) -> Option<Shown> {
        let buffer = self.buffer_in(Some(window.0));
        let window = self.window_manager.window(window)?;
        Some((window.cursor_line(), window.cx, buffer))
    }
}
