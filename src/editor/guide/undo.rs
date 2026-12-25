//! What a request changed, and how `u` takes all of it back at once.

use std::collections::HashMap;

use ropey::Rope;

use super::{
    done,
    late::LateEdit,
    places::{line_after_changes, Spot},
    refused,
};
use crate::{
    buffer::BufferId,
    editor::{
        render_buffer::RenderBuffer, Action, Editor, EditorEventSnapshot, FocusTarget,
        PluginSnapshots,
    },
    log,
    plugin::Runtime,
    ui::{guide::Fact, guide_light::Tone},
    undo::HistoryDirection,
    window::{WindowArrangement, WindowId},
};

/// What `u` can take back.
#[derive(Default)]
pub(super) struct Undo {
    checkpoint: Option<Checkpoint>,
    /// The user agreed to something that lasts, so nothing of its request can be taken
    /// back.
    pub(super) lasting: bool,
}

impl Undo {
    /// The checkpoint of an earlier request, before this one makes its own.
    pub(super) fn take_earlier(&mut self, turn: u64) -> Option<Checkpoint> {
        self.checkpoint
            .take_if(|checkpoint| checkpoint.turn != turn)
    }

    /// After a step. As long as the request changed nothing, `u` still takes back the
    /// earlier one.
    pub(super) fn note_step(
        &mut self,
        opened: Vec<BufferId>,
        changed: bool,
        waits: bool,
        earlier: Option<Checkpoint>,
    ) {
        let Some(checkpoint) = &mut self.checkpoint else {
            return;
        };
        checkpoint.opened.extend(opened);
        checkpoint.changed |= changed;
        let nothing = !checkpoint.changed && checkpoint.toggled.is_empty();
        if nothing && !waits && earlier.is_some() {
            self.checkpoint = earlier;
        }
    }
}

/// How things were before a request changed them.
pub(super) struct Checkpoint {
    turn: u64,
    arrangement: WindowArrangement,
    /// What each window showed. A closed one needs it to come back.
    shown: Vec<(WindowId, BufferId)>,
    /// The text of each of these windows and the line of its cursor.
    texts: HashMap<WindowId, (Rope, usize)>,
    /// Terminals and empty buffers that the request opened.
    opened: Vec<BufferId>,
    /// Where the cursor was in windows that the request moved it in.
    jumped: Vec<Jumped>,
    /// Commands that undo themselves when they run again.
    toggled: Vec<Toggled>,
    edited: Vec<Edited>,
    /// False until something changed that can be taken back.
    changed: bool,
    /// The layout before the request, and as it left it. What it did not change is not
    /// taken back, and what the user changed since is theirs.
    was: Layout,
    left: Layout,
}

struct Toggled {
    window: WindowId,
    action: Action,
    /// What it was switched to. If it is something else now, the user did that.
    left: Option<bool>,
}

/// What `u` takes back besides text and cursors.
#[derive(Debug, Clone, PartialEq)]
struct Layout {
    splits: String,
    zoomed: Option<FocusTarget>,
    relative_line_numbers: Option<bool>,
    focus: Option<FocusTarget>,
    /// Without room for a split, a terminal takes the window of another one.
    terminals: HashMap<WindowId, BufferId>,
}

/// A buffer whose text a request changed, as places in its undo history.
struct Edited {
    buffer: BufferId,
    before: Option<String>,
    after: Option<String>,
}

/// A window in which a request moved the cursor.
struct Jumped {
    window: WindowId,
    from: Spot,
    /// What it showed afterwards.
    landed: BufferId,
}

impl Editor {
    /// `u` must not promise to take back something that lasts.
    pub(super) fn settle_lasting(&mut self) {
        if std::mem::take(&mut self.guide.undo.lasting) {
            self.guide.undo.checkpoint = None;
        }
    }

    /// Notes that a buffer's text changed since `before`, so that undo can go back.
    pub(super) fn note_guide_edit(&mut self, id: BufferId, before: Option<String>) {
        let mut files = self.buffer_manager.iter();
        if let Some(after) = files.find(|file| file.id() == id).map(latest_change) {
            self.note_edit_between(id, before, after);
        }
    }

    fn note_edit_between(&mut self, id: BufferId, before: Option<String>, after: Option<String>) {
        let Some(checkpoint) = &mut self.guide.undo.checkpoint else {
            return;
        };
        if after == before {
            return;
        }
        match checkpoint.edited.iter_mut().find(|edit| edit.buffer == id) {
            Some(edit) if edit.after == before => edit.after = after,
            // Someone else changed it in between. Then undo is not offered.
            Some(_) => {}
            None => checkpoint.edited.push(Edited {
                buffer: id,
                before,
                after,
            }),
        }
    }

    /// A step moved the cursor of a window, or opened another file in it.
    pub(super) fn note_guide_jump(&mut self, window: WindowId, from: Spot) {
        let landed = self.current_buffer().id();
        let Some(checkpoint) = &mut self.guide.undo.checkpoint else {
            return;
        };
        match checkpoint.jumped.iter_mut().find(|j| j.window == window) {
            Some(jump) => jump.landed = landed,
            None => checkpoint.jumped.push(Jumped {
                window,
                from,
                landed,
            }),
        }
    }

    pub(super) fn note_guide_toggle(&mut self, window: WindowId, action: &Action) {
        let left = self.toggle_state(window, action);
        if let Some(checkpoint) = &mut self.guide.undo.checkpoint {
            checkpoint.toggled.push(Toggled {
                window,
                action: action.clone(),
                left,
            });
        }
    }

    /// Takes over a change that arrived after its command.
    pub(super) fn note_guide_change(&mut self, window: WindowId, edits: Vec<LateEdit>) {
        for edit in edits {
            self.note_edit_between(edit.buffer, edit.before, edit.after);
        }
        let shows = self.buffer_in(Some(window.0));
        self.note_guide_windows();
        if let Some(checkpoint) = &mut self.guide.undo.checkpoint {
            checkpoint.changed = true;
            let jump = checkpoint
                .jumped
                .iter_mut()
                .find(|jump| jump.window == window);
            if let (Some(jump), Some(shows)) = (jump, shows) {
                jump.landed = shows;
            }
        }
    }

    /// Takes a checkpoint before the first change of a request.
    pub(super) fn remember_for_guide(&mut self) {
        if self
            .guide
            .undo
            .checkpoint
            .as_ref()
            .is_some_and(|checkpoint| checkpoint.turn == self.guide.request.turn)
        {
            return;
        }
        self.guide.undo.checkpoint = Some(Checkpoint {
            turn: self.guide.request.turn,
            arrangement: self.window_manager.arrangement(),
            shown: self.shown_buffers(),
            texts: self.shown_texts(),
            opened: Vec::new(),
            jumped: Vec::new(),
            toggled: Vec::new(),
            edited: Vec::new(),
            changed: false,
            was: self.guide_layout(),
            left: self.guide_layout(),
        });
    }

    fn shown_texts(&self) -> HashMap<WindowId, (Rope, usize)> {
        let files = self.guide_file_windows(None).into_iter();
        files
            .filter_map(|(id, index)| {
                let line = self.window_manager.window(id)?.cursor_line();
                let text = self.buffer_manager[index].contents_snapshot();
                Some((id, (text, line)))
            })
            .collect()
    }

    /// Windows that came back show the place from before. The text can have changed
    /// while they were closed.
    fn correct_reopened_windows(&mut self, checkpoint: &Checkpoint, open: &[WindowId]) {
        for (id, index) in self.guide_file_windows(None) {
            let Some((before, line)) = checkpoint.texts.get(&id).filter(|_| !open.contains(&id))
            else {
                continue;
            };
            let file = &self.buffer_manager[index];
            let line = line_after_changes(before, *line, &file.contents_snapshot());
            let (pos, top) = (file.pos, file.vtop);
            let at = self.window_manager.window_index(id);
            let mut windows = self.window_manager.windows_mut();
            let Some(window) = at.and_then(|at| windows.get_mut(at)) else {
                continue;
            };
            if let Some(line) = line {
                window.vtop = line.saturating_sub(window.cy);
                window.cy = line - window.vtop;
            } else {
                // As for any file that a window shows again.
                let vx = window.vx;
                window.show_buffer(index, pos, top, vx);
            }
        }
    }

    /// Whether `u` would show this buffer again, so it has to stay.
    pub(in crate::editor) fn guide_can_bring_back(&self, id: BufferId) -> bool {
        self.guide
            .undo
            .checkpoint
            .as_ref()
            .is_some_and(|checkpoint| {
                checkpoint.shown.iter().any(|(_, buffer)| *buffer == id) && self.guide_can_undo()
            })
    }

    fn guide_layout(&self) -> Layout {
        Layout {
            splits: self.window_manager.shape(),
            zoomed: self.zoomed_pane.clone(),
            relative_line_numbers: self.config.relative_line_numbers,
            focus: self.current_focus_target(),
            terminals: self
                .shown_buffers()
                .into_iter()
                .filter(|(_, buffer)| self.terminals.pane(*buffer).is_some())
                .collect(),
        }
    }

    pub(super) fn note_guide_windows(&mut self) {
        let left = self.guide_layout();
        if let Some(checkpoint) = &mut self.guide.undo.checkpoint {
            checkpoint.left = left;
        }
    }

    /// Which way a display option is switched in a window.
    pub(super) fn toggle_state(&self, window: WindowId, action: &Action) -> Option<bool> {
        let window = self.window_manager.window(window)?;
        match action {
            Action::ToggleWrap => Some(window.wrap),
            Action::ToggleMarkdownTables => window.markdown_tables,
            Action::ToggleMarkdownConceal => window.markdown_conceal,
            Action::ToggleMarkdownExtendedMarks => window.markdown_extended_marks,
            Action::ToggleMarkdownMermaid => window.markdown_mermaid,
            Action::ToggleMarkdownFrontmatter => window.markdown_frontmatter,
            Action::ToggleMarkdownMath => window.markdown_math,
            Action::ToggleBloodMode => Some(self.wears_blood()),
            _ => None,
        }
    }

    fn is_as_toggled(&self, toggled: &Toggled) -> bool {
        self.toggle_state(toggled.window, &toggled.action) == toggled.left
    }

    pub(super) fn guide_can_undo(&self) -> bool {
        self.guide
            .undo
            .checkpoint
            .as_ref()
            .is_some_and(|checkpoint| {
                let (was, left) = (&checkpoint.was, &checkpoint.left);
                (checkpoint.changed || checkpoint.toggled.iter().any(|one| self.is_as_toggled(one)))
                    && !self.guide.undo.lasting
                    && self.guide.late.is_none()
                    // If the user changed the splits again, going back would undo that too.
                    && (was.splits == left.splits || left.splits == self.window_manager.shape())
                    // Text that was changed again since belongs to the user.
                    && checkpoint.edited.iter().all(|edit| {
                        self.buffer_manager
                            .iter()
                            .find(|buffer| buffer.id() == edit.buffer)
                            .is_some_and(|buffer| {
                                latest_change(buffer) == edit.after
                                    && !buffer.undo_history.is_transaction_active()
                                    && buffer.undo_history.way_to(edit.before.as_deref()).is_some()
                            })
                    })
            })
    }

    /// Whether `u` works now. In a running answer it takes back only what that answer
    /// did, and it neither skips a question nor leaves a result that comes afterwards.
    pub(super) fn undo_is_offered(&self) -> bool {
        let own = |checkpoint: &Checkpoint| checkpoint.turn == self.guide.request.turn;
        let settled = self.guide.search.is_none()
            && !self.guide.consent.has_steps()
            && self.guide.undo.checkpoint.as_ref().is_some_and(own);
        self.guide_can_undo() && (settled || !self.guide.request.is_running())
    }

    /// Focus, layout and undo change without an action, so plugins would miss them.
    pub(super) async fn tell_plugins_of_guide(
        &mut self,
        before: EditorEventSnapshot,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        self.notify_editor_event_changes(before, runtime, "Guide", PluginSnapshots::CheckForChanges)
            .await
    }

    /// Takes back everything the last request did.
    pub(super) async fn undo_guide(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<Fact> {
        let before = self.event_snapshot();
        let look = self.guide_look();
        let restored = self.restore_for_guide(buffer, runtime).await;
        let fact = restored.unwrap_or_else(|error| {
            log!("guide: undo failed: {error:#}");
            Fact {
                told: Some("Undo".into()),
                ..refused(format!("Could not take back everything: {error:#}"))
            }
        });
        if fact.done {
            self.light_up_changes(&look, None, Tone::Ash);
        }
        self.tell_plugins_of_guide(before, runtime).await?;
        Ok(fact)
    }

    /// Goes back in the undo history of each buffer that the request edited, with red's
    /// own undo, so that language servers and plugins follow.
    async fn revert_guide_edits(
        &mut self,
        edits: Vec<Edited>,
        jumped: &[Jumped],
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        for edit in edits {
            let Some(index) = self.preview_buffer_index(edit.buffer) else {
                continue;
            };
            // Undo moves the cursor of its window to the change. That window gets its
            // place back later, or right here if the request never moved it.
            let moved = |window: &&crate::window::Window| {
                let known = jumped.iter().any(|jump| jump.window == window.id);
                window.buffer_index == index && known
            };
            let windows = self.window_manager.windows();
            let window = windows.iter().position(moved);
            let other = windows
                .iter()
                .position(|window| window.buffer_index == index);
            let borrowed = window.is_none();
            let window = window.or(other);
            self.panel_manager.focus_editor();
            if let Some(window) = window {
                self.set_active_window(window);
            }
            let place = borrowed.then(|| self.guide_spot());
            let hidden = window.is_none().then(|| {
                (
                    self.buffer_manager.active_index(),
                    self.active_buffer_view(),
                )
            });
            if hidden.is_some() {
                self.set_current_buffer(buffer, index).await?;
            }
            let way = self
                .current_buffer()
                .undo_history
                .way_to(edit.before.as_deref());
            if let Some((direction, steps)) = way {
                let action = match direction {
                    HistoryDirection::Undo => Action::Undo,
                    HistoryDirection::Redo => Action::Redo,
                };
                for _ in 0..steps {
                    self.execute_with_tracking(&action, buffer, runtime, false)
                        .await?;
                }
            }
            if let (Some(_), Some(place)) = (window, place) {
                self.return_to_guide_spot(place);
            }
            if let Some((index, view)) = hidden {
                self.set_current_buffer(buffer, index).await?;
                self.restore_active_view(view);
            }
        }
        Ok(())
    }

    async fn restore_for_guide(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<Fact> {
        let can_undo = self.guide_can_undo();
        let Some(mut checkpoint) = self.guide.undo.checkpoint.take().filter(|_| can_undo) else {
            return Ok(refused("There is nothing of mine to undo"));
        };
        self.close_guide_menu();
        let now = self.guide_layout();
        self.switch_back(&checkpoint.toggled, buffer, runtime)
            .await?;
        let edited = std::mem::take(&mut checkpoint.edited);
        self.revert_guide_edits(edited, &checkpoint.jumped, buffer, runtime)
            .await?;
        let jumped = std::mem::take(&mut checkpoint.jumped);
        self.return_from_jumps(jumped, buffer).await?;
        self.restore_windows(&checkpoint, &now);
        let kept = self.end_opened(&checkpoint.opened);
        self.restore_display(&checkpoint, &now);
        self.layout_cache.borrow_mut().clear();
        self.force_full_redraw = true;
        self.render(buffer)?;
        Ok(done(if kept {
            "Back as before. The busy terminal keeps running"
        } else {
            "Back as before"
        }))
    }

    /// Switches display options again, unless the user did that since.
    async fn switch_back(
        &mut self,
        toggled: &[Toggled],
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        for toggled in toggled.iter().rev() {
            if !self.is_as_toggled(toggled) {
                continue;
            }
            if let Some(index) = self.window_manager.window_index(toggled.window) {
                self.set_active_window(index);
                self.execute_with_tracking(&toggled.action, buffer, runtime, false)
                    .await?;
            }
        }
        Ok(())
    }

    async fn return_from_jumps(
        &mut self,
        jumped: Vec<Jumped>,
        buffer: &mut RenderBuffer,
    ) -> anyhow::Result<()> {
        for jump in jumped {
            let Some(window) = self.window_manager.window_index(jump.window) else {
                continue;
            };
            self.panel_manager.focus_editor();
            self.set_active_window(window);
            // If the user opened another file there since, leave that alone.
            if ![jump.from.view.id, jump.landed].contains(&self.current_buffer().id()) {
                continue;
            }
            // An ordinary switch first, so that plugins and the language server hear
            // about it.
            if let Some(index) = self.preview_buffer_index(jump.from.view.id) {
                if index != self.buffer_manager.active_index() {
                    self.set_current_buffer(buffer, index).await?;
                }
            }
            self.return_to_guide_spot(jump.from);
        }
        Ok(())
    }

    /// Brings back windows that were closed, and terminals that another one replaced.
    fn restore_windows(&mut self, checkpoint: &Checkpoint, now: &Layout) {
        let closed: HashMap<WindowId, usize> = checkpoint
            .shown
            .iter()
            .filter_map(|(window, buffer)| Some((*window, self.preview_buffer_index(*buffer)?)))
            .collect();
        let (was, left) = (&checkpoint.was, &checkpoint.left);
        for (window, terminal) in &was.terminals {
            let shows = now.terminals.get(window);
            let replaced = shows != Some(terminal) && shows == left.terminals.get(window);
            let at = self.window_manager.window_index(*window);
            let index = self.preview_buffer_index(*terminal);
            if let (true, Some(at), Some(index)) = (replaced, at, index) {
                self.show_in_window(at, index, /*behind*/ false);
            }
        }
        if was.splits != left.splits {
            let open: Vec<_> = self.shown_buffers().into_iter().map(|one| one.0).collect();
            self.update_window_layout(|windows| {
                windows.restore_arrangement(&checkpoint.arrangement, &closed)
            });
            self.correct_reopened_windows(checkpoint, &open);
        }
    }

    /// Ends the terminals and empty buffers that the request opened, unless something
    /// runs in them. Returns whether one of them stays.
    fn end_opened(&mut self, opened: &[BufferId]) -> bool {
        let opened: Vec<BufferId> = self
            .buffer_manager
            .iter()
            .filter(|buffer| opened.contains(&buffer.id()))
            // Neither what the agent took over nor what the user wrote into since.
            .filter(|buffer| {
                let pane = self.terminals.pane(buffer.id());
                pane.is_none_or(|pane| pane.agent.is_none()) && !buffer.is_dirty()
            })
            .map(|buffer| buffer.id())
            .collect();
        let mut kept = false;
        for id in opened {
            let shown = self.shown_buffers().iter().any(|(_, buffer)| *buffer == id);
            if shown || self.terminal_is_busy(id) {
                kept = true;
            } else {
                self.terminals.end(id);
                self.drop_hidden_buffer(id);
            }
        }
        kept
    }

    /// Focus, zoom and line numbers, if the request changed them and the user has not
    /// touched them since.
    fn restore_display(&mut self, checkpoint: &Checkpoint, now: &Layout) {
        let (was, left) = (&checkpoint.was, &checkpoint.left);
        let focus = if now.focus == left.focus {
            &was.focus
        } else {
            &now.focus
        };
        if let Some(focus) = focus {
            self.focus_target(focus);
        }
        let zoomed = if now.zoomed == left.zoomed {
            &was.zoomed
        } else {
            &now.zoomed
        };
        self.clear_pane_zoom();
        self.zoomed_pane = zoomed.clone();
        if now.relative_line_numbers == left.relative_line_numbers {
            self.config.relative_line_numbers = was.relative_line_numbers;
        }
    }
}

/// The newest change in a buffer's undo history. `None` is the text as it was opened.
pub(super) fn latest_change(buffer: &crate::buffer::Buffer) -> Option<String> {
    let latest = buffer.undo_history.latest_transaction()?;
    Some(latest.id.clone())
}
