//! Results that come after their step: from a language server, a save or a search
//! through the project. The steps behind it wait.

use std::{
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
    command_palette::Effect,
    editor::Editor,
    explore::{files_defining, repo_root},
    guide::reach::Command,
    ui::guide_light::Tone,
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
    before: String,
    pub(super) window: WindowId,
    pub(super) buffer: BufferId,
    text: Option<String>,
    fact: usize,
    /// Whether the result is a place worth naming.
    place: bool,
    /// For a save, the files that have to be on disk afterwards.
    pub(super) saves: Option<Vec<BufferId>>,
    /// A formatter that finds nothing to change has done its work. This is the message
    /// from before, since a new one says that it failed.
    formats: Option<Option<String>>,
    look: Look,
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
    pub(super) fn wait_for_result(
        &mut self,
        command: &Command,
        effect: Option<Effect>,
        outcome: &Outcome,
    ) {
        let Outcome { window, file, .. } = *outcome;
        self.guide.late = Some(Late {
            until: Instant::now() + LATE,
            before: self.late_print(window, file),
            window,
            buffer: file,
            text: outcome.text.clone(),
            fact: self.guide.layer.exchange.facts.len(),
            place: matches!(effect, Some(Effect::Moves | Effect::Edits)),
            saves: outcome.saves.clone(),
            formats: (command.id == FORMAT).then(|| self.last_error.clone()),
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
        let Some(late) = &self.guide.late else {
            return;
        };
        let changed = self.late_print(late.window, late.buffer) != late.before;
        // Formatting changes the text before the file is written, and that can fail.
        let (over, worked) = match &late.saves {
            Some(files) => {
                let over = !self.save_is_pending(files);
                (over, over && !self.has_unsaved(files))
            }
            None if changed => (true, true),
            None => match &late.formats {
                Some(message) => {
                    let over = !self.is_formatting(late.buffer);
                    (over, over && *message == self.last_error)
                }
                None => (false, false),
            },
        };
        if !over && late.until > Instant::now() {
            return;
        }
        let late = self.guide.late.take().expect("checked above");
        self.guide.dirty = true;
        self.note_late_places(&late);
        if changed {
            self.note_guide_change(late.window, late.buffer, late.text);
            self.light_up_changes(&late.look, None, Tone::Ember);
        }
        if worked {
            let name = self.guide_window_name(late.window);
            let line = self
                .window_manager
                .window(late.window)
                .map_or(0, |window| window.cursor_line() + 1);
            if let Some(fact) = self.guide.layer.exchange.facts.get_mut(late.fact) {
                fact.done = true;
                if late.formats.is_some() && !changed {
                    fact.text = format!("{}: nothing to change", fact.text);
                } else if late.place {
                    fact.text = format!("{}, line {line} of {name}", fact.text);
                }
            }
        } else {
            self.guide.request.so_far.broken = true;
            let message = self.message_after_command().map(|(_, text)| text);
            if let Some(fact) = self.guide.layer.exchange.facts.get_mut(late.fact) {
                let why = message.unwrap_or_else(|| match late.saves {
                    Some(_) => "not saved yet".into(),
                    None => "nothing changed".into(),
                });
                fact.told = Some(fact.text.clone());
                fact.text = format!("{}: {why}", fact.text);
            }
        }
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

    /// What a late result can change, for comparing: the cursor and the file of one window,
    /// and the text of one buffer.
    fn late_print(&self, window: WindowId, buffer: BufferId) -> String {
        let shown = self.window_manager.window(window).map(|window| {
            let shows = self.buffer_manager.get(window.buffer_index);
            (
                window.cursor_line(),
                window.cx,
                shows.map(|buffer| buffer.id()),
            )
        });
        let text = self
            .buffer_manager
            .iter()
            .find(|file| file.id() == buffer)
            .map(|file| (latest_change(file), file.is_dirty()));
        format!("{shown:?} {text:?}")
    }
}
