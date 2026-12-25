//! Runs one of red's commands as a step, and finds out what came of it.

use std::collections::HashSet;

use crossterm::event::Event;

use super::{done, keys::Away, refused, undo::latest_change, CLOSE, CLOSE_OTHERS};
use crate::{
    buffer::BufferId,
    command_palette::{CommandPaletteEntry, Effect},
    editor::{
        agent_watch::Place, render_buffer::RenderBuffer, save::ALREADY_FORMATTED, Action, Editor,
        FocusTarget, Mode,
    },
    guide::reach::{
        self, Command, FocusAfter, Takes, COMMAND_MENU, FOCUS, GO_TO, NEW_TERMINAL, SHORTCUT_LIST,
    },
    log,
    plugin::Runtime,
    ui::{guide::Fact, guide_light::Tone},
    window::{Direction, WindowId},
};

pub(super) const FORMAT: &str = "lsp.format";
const SAVE_AND_QUIT: &str = "file.save_and_quit";

/// What a command left behind, for telling whether it worked.
pub(super) struct Outcome {
    /// Where it ran, and the buffer that was there.
    pub(super) window: WindowId,
    pub(super) file: BufferId,
    /// The newest change in that buffer from before.
    pub(super) text: Option<String>,
    /// The line of the cursor afterwards.
    line: usize,
    /// Something is different, apart from going to its window.
    acted: bool,
    /// Something is different at all.
    changed: bool,
    /// The next step acts in another place.
    arrived: bool,
    /// For a save, the files that have to be on disk afterwards.
    pub(super) saves: Option<Vec<BufferId>>,
    /// What red said, and whether that is a problem.
    message: Option<(bool, String)>,
}

impl Outcome {
    fn has_problem(&self) -> bool {
        self.message.as_ref().is_some_and(|(problem, _)| *problem)
    }
}

/// Each text is for the user.
enum StepResult {
    Done(String),
    /// A language server or another program still has to answer.
    Later,
    Failed(String),
}

impl Editor {
    /// What a command can change, for comparing before and after.
    pub(super) fn guide_fingerprint(&self) -> String {
        let windows: Vec<_> = self
            .window_manager
            .windows()
            .into_iter()
            .map(|window| {
                let shows = self.buffer_manager.get(window.buffer_index);
                // What a program prints is not the work of a command.
                let file = shows.filter(|buffer| !buffer.terminal);
                (
                    (window.id, window.position, window.size, window.wrap),
                    shows.map(|buffer| buffer.id()),
                    file.map(|buffer| (buffer.is_dirty(), window.cursor_line(), window.cx)),
                )
            })
            .collect();
        format!(
            "{windows:?} {:?} {:?} {:?} {:?}",
            self.guide_texts(),
            self.current_focus_target(),
            self.zoomed_pane,
            self.config.relative_line_numbers,
        )
    }

    /// Where the next step acts: the focused pane, its buffer and the cursor.
    pub(super) fn guide_place(&self) -> (Option<FocusTarget>, BufferId, usize, usize) {
        let (window, shows) = (self.window(), self.current_buffer());
        let cursor = match shows.terminal {
            true => (0, 0),
            false => (window.cursor_line(), window.cx),
        };
        (self.current_focus_target(), shows.id(), cursor.0, cursor.1)
    }

    /// After a step that moved the focus: whether an edit has a file to act on.
    fn note_guide_place(&mut self) {
        let window = self.window_manager.active_stable_window_id();
        let on_file = !self.panel_manager.has_focused_panel()
            && self
                .guide_file_windows(None)
                .first()
                .is_some_and(|(id, _)| Some(*id) == window);
        self.guide.request.so_far.off_file = !on_file;
    }

    /// Where each buffer is in its undo history.
    fn guide_texts(&self) -> Vec<(BufferId, Option<String>)> {
        self.buffer_manager
            .iter()
            .filter(|buffer| !buffer.terminal)
            .map(|buffer| (buffer.id(), latest_change(buffer)))
            .collect()
    }

    pub(super) async fn run_guide_command(
        &mut self,
        command: &Command,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<Fact> {
        self.check_places();
        let turn = self.guide.request.turn;
        // Something that changed nothing must not replace what `u` takes back.
        let earlier = self.guide.undo.take_earlier(turn);
        let effect = self.guide.catalog.command(&command.id).map(|c| c.effect);
        let display_only =
            effect.is_none_or(|e| matches!(e, Some(Effect::Looks | Effect::Toggles)));
        // Another window must not go on with what was being typed in this one.
        let leaves = reach::focus_after(&command.id, effect.flatten()) != FocusAfter::Kept
            || [CLOSE, CLOSE_OTHERS].contains(&command.id.as_str());
        if leaves || !display_only {
            self.end_typing_for_guide(buffer, runtime).await?;
        }
        self.remember_for_guide();
        let before = self.event_snapshot();
        let texts = self.guide_texts();
        let looks = self.guide_fingerprint();
        let look = self.guide_look();
        let known: HashSet<BufferId> = self.buffer_manager.iter().map(|b| b.id()).collect();
        let was_deferred = self.defer_motion_render;
        let result = Box::pin(self.try_guide_command(command, buffer, runtime)).await;
        self.defer_motion_render = was_deferred;
        let fact = result.unwrap_or_else(|error| self.guide_command_failed(command, &error));
        self.note_places(command.id == GO_TO && fact.done);
        let opened = self.buffers_opened_since(&known);
        for (id, text) in texts {
            self.note_guide_edit(id, text);
        }
        let changed = self.guide_fingerprint() != looks;
        if changed {
            self.light_up_changes(&look, command.window, Tone::Ember);
        }
        let late = self.guide.late.is_some();
        self.guide.undo.note_step(opened, changed, late, earlier);
        self.note_guide_windows();
        self.tell_plugins_of_guide(before, runtime).await?;
        // For every command alike, so that none can be forgotten: a step that did not
        // work leaves the next one in a place that the model did not mean.
        let waits = late || self.guide.search.is_some();
        self.guide.request.so_far.broken |= !fact.done && !fact.already && !waits;
        Ok(fact)
    }

    /// By key, a command that fails shows a message. Here it is a step that failed.
    fn guide_command_failed(&mut self, command: &Command, error: &anyhow::Error) -> Fact {
        log!("guide: {} failed: {error:#}", command.id);
        self.guide.search = None;
        let entry = self.guide.catalog.command(&command.id);
        let title = entry.map_or_else(|| "That".to_string(), |entry| entry.title.clone());
        Fact {
            told: Some(title.clone()),
            ..refused(format!("{title}: {error:#}"))
        }
    }

    /// Terminals and empty buffers that a command left behind.
    fn buffers_opened_since(&self, known: &HashSet<BufferId>) -> Vec<BufferId> {
        self.buffer_manager
            .iter()
            .filter(|buffer| buffer.terminal || buffer.file.is_none())
            .map(|buffer| buffer.id())
            .filter(|id| !known.contains(id))
            .collect()
    }

    /// What the user is typing becomes their own undo step. It has to end before the
    /// place in the history is noted, or `u` would take it back too.
    pub(super) async fn end_typing_for_guide(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        // Helix has a session of its own, and only its Escape ends an insertion there.
        // The first one may only cancel a key that waits for another.
        #[cfg(feature = "helix")]
        if self.config.editing_model == crate::config::EditingModel::Helix {
            for _ in 0..2 {
                let Some(owner) = self.felix_owner().filter(|_| self.is_insert()) else {
                    break;
                };
                let key = "<esc>".to_string();
                self.execute_with_tracking(
                    &Action::FelixInput { key, owner },
                    buffer,
                    runtime,
                    false,
                )
                .await?;
            }
            return Ok(());
        }
        if self.is_insert() {
            self.execute_with_tracking(&Action::EnterMode(Mode::Normal), buffer, runtime, false)
                .await?;
        }
        Ok(())
    }

    async fn try_guide_command(
        &mut self,
        command: &Command,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<Fact> {
        let named = command.window.map(WindowId);
        if named.is_some_and(|id| self.window_manager.window(id).is_none()) {
            return Ok(refused("That window is not open any more"));
        }
        if command.id == FOCUS {
            let window = named.expect("parsing requires a window");
            return self.focus_for_guide(window, buffer);
        }
        if command.id == GO_TO {
            return self.guide_go_to(command, buffer, runtime).await;
        }
        let Some(entry) = self.guide.catalog.command(&command.id).cloned() else {
            return Ok(refused("That command is not available here"));
        };
        if reach::focus_after(&command.id, entry.effect) == FocusAfter::Menu {
            self.open_guide_menu(command, &entry, buffer, runtime).await
        } else {
            self.act_for_guide(command, &entry, buffer, runtime).await
        }
    }

    fn focus_for_guide(
        &mut self,
        window: WindowId,
        buffer: &mut RenderBuffer,
    ) -> anyhow::Result<Fact> {
        let before = self.guide_fingerprint();
        let key = self.guide_focus_key(window);
        self.focus_target(&FocusTarget::Window(window));
        self.render(buffer)?;
        self.note_guide_windows();
        let name = self.guide_window_name(window);
        let arrived = self.current_focus_target() == Some(FocusTarget::Window(window));
        self.note_guide_place();
        Ok(if !arrived {
            refused(format!("The focus cannot go to {name}"))
        } else if self.guide_fingerprint() == before {
            Fact {
                already: true,
                ..refused(format!("The focus is already on {name}"))
            }
        } else {
            Fact {
                key,
                ..done(format!("Focus on {name}"))
            }
        })
    }

    /// Runs a command in its window, as its key would, and compares before and after.
    async fn act_for_guide(
        &mut self,
        command: &Command,
        entry: &CommandPaletteEntry,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<Fact> {
        let before = self.guide_fingerprint();
        let origin = self.current_focus_target();
        self.go_to_window_of(command, entry.effect);
        let window = self.window().id;
        let action = match self.action_for_guide(command, entry, window) {
            Ok(action) => action,
            Err(why) => return Ok(refused(why)),
        };
        let title = self.title_of_step(command, entry, window);
        let from = self.guide_spot();
        let (file, text) = (from.view.id, latest_change(self.current_buffer()));
        // Going to the window that it acts on is not yet what the user asked for.
        let untouched = self.guide_fingerprint();
        let place = self.guide_place();

        let was_deferred = std::mem::replace(&mut self.defer_motion_render, true);
        let earlier_message = self.last_error.take();
        let quits = match command.side.filter(|_| command.id == NEW_TERMINAL) {
            Some(side) => {
                self.clear_pane_zoom();
                self.open_terminal_at(None, Place::Beside(side), buffer)
                    .await
                    .map(|()| false)
            }
            None => self.execute(&action, buffer, runtime).await,
        };
        let message = self.message_after_command();
        if message.is_none() {
            self.last_error = earlier_message;
        }
        let acted = self.guide_fingerprint() != untouched;
        let arrived = self.guide_place() != place;
        let line = self.buffer_line() + 1;
        match entry.effect {
            Some(Effect::Toggles) => self.note_guide_toggle(window, &action),
            Some(Effect::Moves | Effect::Edits) => self.note_guide_jump(window, from),
            _ => {}
        }
        self.settle_focus(command, entry.effect, origin, arrived);
        self.defer_motion_render = was_deferred;
        self.guide.quit |= quits?;
        self.render(buffer)?;
        self.note_guide_windows();
        if entry.effect.is_none() {
            // A plugin may open a picker a moment later.
            self.expect_guide_menu();
        }

        let outcome = Outcome {
            window,
            file,
            text,
            line,
            acted,
            arrived,
            changed: self.guide_fingerprint() != before,
            saves: self.files_saved_by(&command.id, file),
            message,
        };
        let key = self.key_of_step(command, entry);
        let result = self.what_came_of(command, entry, &action, &title, &outcome);
        let problem = outcome.has_problem();
        let (done, text) = match result {
            StepResult::Done(text) => (true, text),
            StepResult::Failed(text) => (false, text),
            StepResult::Later => {
                self.wait_for_result(command, entry.effect, &outcome);
                (false, title.clone())
            }
        };
        // A link can open in a split while the focus stays where it is.
        let leads = matches!(entry.effect, Some(Effect::Focuses | Effect::Moves));
        self.guide.request.so_far.broken |= done && leads && !arrived;
        // The message can have paths and terminal titles in it. Those stay here.
        let told = outcome
            .message
            .filter(|(_, why)| text.ends_with(why.as_str()))
            .map(|_| title);
        Ok(Fact {
            done,
            already: entry.effect == Some(Effect::Looks) && !problem,
            text,
            told,
            key,
        })
    }

    /// The focus goes back to where it was, unless the command was to move it.
    fn settle_focus(
        &mut self,
        command: &Command,
        effect: Option<Effect>,
        origin: Option<FocusTarget>,
        arrived: bool,
    ) {
        let focuses = effect == Some(Effect::Focuses);
        let stays = reach::focus_after(&command.id, effect) == FocusAfter::Kept;
        if let Some(origin) = origin.filter(|_| stays || (focuses && !arrived)) {
            self.focus_target(&origin);
        }
        if focuses && ![NEW_TERMINAL, "terminal.toggle"].contains(&command.id.as_str()) {
            self.note_guide_place();
        } else if focuses || effect == Some(Effect::Moves) {
            self.guide.request.so_far.off_file = false;
        }
    }

    /// Window commands act on the active window, so the one that is meant becomes that.
    /// Without a named one, what acts on text goes to a file.
    fn go_to_window_of(&mut self, command: &Command, effect: Option<Effect>) {
        if reach::takes(&command.id) == Takes::Nothing && command.id != "window.balance" {
            return;
        }
        let target = command.window.map(WindowId).or_else(|| {
            let files = self.guide_file_windows(None);
            let file = files.first().filter(|_| acts_on_text(&command.id, effect));
            file.map(|(id, _)| *id)
        });
        let was_deferred = std::mem::replace(&mut self.defer_motion_render, true);
        // They act on a focused pane when there is one.
        self.panel_manager.focus_editor();
        if let Some(index) = target.and_then(|id| self.window_manager.window_index(id)) {
            self.set_active_window(index);
        }
        self.defer_motion_render = was_deferred;
    }

    /// What red has to run for a step, or why it must not run here.
    fn action_for_guide(
        &self,
        command: &Command,
        entry: &CommandPaletteEntry,
        window: WindowId,
    ) -> Result<Action, String> {
        if command.whole {
            let lines = self.defined_lines();
            let sized = Command {
                cells: Some(lines.ok_or("Go to a function or type first")?),
                ..command.clone()
            };
            return Ok(sized.action(entry));
        }
        if entry.effect == Some(Effect::Edits) && !self.guide.places.is_certain(window) {
            return Err(format!(
                "{}: not done, because the cursor or the text changed in the meantime",
                entry.title
            ));
        }
        Ok(match command.action(entry) {
            // "Comment these lines" means the selected ones.
            Action::ToggleCommentLines(_) if command.cells.is_none() && self.is_visual() => {
                Action::ToggleCommentSelection
            }
            action => action,
        })
    }

    /// What the user reads that it did.
    fn title_of_step(
        &self,
        command: &Command,
        entry: &CommandPaletteEntry,
        window: WindowId,
    ) -> String {
        let title = &entry.title;
        if command.id == CLOSE {
            return format!("{title}: {}", self.guide_window_name(window));
        }
        match command.side {
            Some(Direction::Right) => format!("{title} on the right"),
            Some(Direction::Left) => format!("{title} on the left"),
            Some(Direction::Up) => format!("{title} above"),
            Some(Direction::Down) => format!("{title} below"),
            None => title.clone(),
        }
    }

    /// The keys that would have done the same, after the step.
    fn key_of_step(&self, command: &Command, entry: &CommandPaletteEntry) -> Option<String> {
        let key = entry.shortcuts.first().cloned().or_else(|| {
            let colon = entry.colon.as_ref()?;
            Some(format!(":{}", colon.trim_start_matches(':')))
        })?;
        let mover = match command.side {
            Some(Direction::Right) => "window.move_to_right",
            Some(Direction::Left) => "window.move_to_left",
            Some(Direction::Up) => "window.move_to_top",
            Some(Direction::Down) | None => return Some(key),
        };
        let Some(mover) = self.guide.catalog.way(mover) else {
            return Some(key);
        };
        // With more windows the second key would move it along the whole edge.
        (self.window_manager.windows().len() == 2).then(|| format!("{key}, {mover}"))
    }

    /// The files that have to be on disk after a command.
    fn files_saved_by(&self, id: &str, file: BufferId) -> Option<Vec<BufferId>> {
        match id {
            "file.save" | SAVE_AND_QUIT => Some(vec![file]),
            "file.save_all" => {
                let files = self.buffer_manager.iter().filter(|file| !file.terminal);
                Some(files.map(|file| file.id()).collect())
            }
            _ => None,
        }
    }

    /// Whether a step did what it says, judged by what it left behind.
    fn what_came_of(
        &self,
        command: &Command,
        entry: &CommandPaletteEntry,
        action: &Action,
        title: &str,
        outcome: &Outcome,
    ) -> StepResult {
        use StepResult::{Done, Failed, Later};
        let id = command.id.as_str();
        let message = outcome.message.as_ref();
        let problem = outcome.has_problem();
        let said = |fallback: &str| {
            let why = message.map_or(fallback, |(_, text)| text);
            format!("{title}: {why}")
        };
        match entry.effect {
            Some(Effect::Moves | Effect::Edits) if outcome.acted => {
                let name = self.guide_window_name(outcome.window);
                Done(format!("{title}, line {} of {name}", outcome.line))
            }
            Some(Effect::Edits)
                if id == FORMAT
                    && message.is_some_and(|(_, text)| text.starts_with(ALREADY_FORMATTED)) =>
            {
                Done(said(""))
            }
            Some(Effect::Moves | Effect::Edits)
                if message.is_none()
                    && id.starts_with("lsp.")
                    && (id != FORMAT || self.is_formatting(outcome.file)) =>
            {
                Later
            }
            Some(Effect::Toggles) => Done(title.into()),
            Some(Effect::Focuses) if outcome.arrived => Done(title.into()),
            Some(Effect::Looks) if outcome.changed || id.starts_with("debug.") => {
                Done(title.into())
            }
            // These leave no other trace than the message.
            Some(Effect::Looks) if message.is_some() && !problem => Done(said("")),
            Some(
                Effect::Looks | Effect::Focuses | Effect::Moves | Effect::Edits | Effect::Opens,
            ) => Failed(said("nothing to change")),
            Some(Effect::Lasts | Effect::Discards) | None => {
                let saves = outcome.saves.as_deref().unwrap_or_default();
                let stays = matches!(action, Action::Quit(_)) || id == SAVE_AND_QUIT;
                if !problem && self.save_is_pending(saves) {
                    // Formatting before a save can take a moment.
                    Later
                } else if self.has_unsaved(saves) || (stays && !self.guide.quit) || problem {
                    Failed(said("it did not work"))
                } else if acts_on_text(id, entry.effect) {
                    Done(format!(
                        "{title}: {}",
                        self.guide_window_name(outcome.window)
                    ))
                } else if message.is_some() {
                    Done(said(""))
                } else {
                    Done(title.into())
                }
            }
        }
    }

    async fn open_guide_menu(
        &mut self,
        command: &Command,
        entry: &CommandPaletteEntry,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<Fact> {
        let foreign = self.current_dialog.is_some() || self.keyboard_shortcuts.is_some();
        if foreign && !matches!(self.guide.keys.away, Some(Away::Menu(_))) {
            // Another menu would replace it, with what the user typed there.
            return Ok(refused("Close what is open in the editor first"));
        }
        self.go_to_window_of(command, entry.effect);
        let topic = command.topic.clone().unwrap_or_default();
        let mode = self.mode;
        self.keyboard_shortcuts = None;
        let action = match command.id.as_str() {
            SHORTCUT_LIST if !topic.is_empty() => Action::SearchKeyboardShortcuts(topic.clone()),
            _ => entry.action.clone(),
        };
        let earlier_message = self.last_error.take();
        self.execute(&action, buffer, runtime).await?;
        let message = self.message_after_command();
        if message.is_none() {
            self.last_error = earlier_message;
        }
        if command.id != SHORTCUT_LIST && !topic.is_empty() {
            if let Some(menu) = &mut self.current_dialog {
                menu.handle_event(&Event::Paste(topic));
            }
            if command.id == COMMAND_MENU && self.enter_would_need_consent() {
                // One key would run it, without the question that Flare has to ask.
                self.execute(&action, buffer, runtime).await?;
            }
        }
        let resizes = action == Action::EnterPaneResizeMode;
        let open = self.menu_is_open() || self.mode != mode || self.has_term();
        // Without a message it may still come.
        let chooses = !resizes && (open || message.is_none());
        // It only said something. Where the user would have chosen a place or a change,
        // that is a step that failed.
        let nothing_to_choose = !open && message.is_some() && reach::is_a_choice(&command.id);
        self.guide.request.so_far.chooses |= chooses && command.id != SHORTCUT_LIST;
        if open {
            self.guide.keys.away = Some(Away::Menu(mode));
        } else {
            self.expect_guide_menu();
        }
        self.render(buffer)?;
        self.note_guide_windows();
        Ok(Fact {
            done: open
                || !(nothing_to_choose || message.as_ref().is_some_and(|(problem, _)| *problem)),
            already: false,
            text: match message {
                Some((_, text)) if !open => format!("{}: {text}", entry.title),
                _ => entry.title.clone(),
            },
            told: Some(entry.title.clone()),
            key: entry.shortcuts.first().cloned(),
        })
    }

    /// The key that would have moved the focus there, if one press does it.
    fn guide_focus_key(&self, target: WindowId) -> Option<String> {
        let index = self.window_manager.window_index(target)?;
        [
            (Direction::Left, "window.left"),
            (Direction::Right, "window.right"),
            (Direction::Up, "window.up"),
            (Direction::Down, "window.down"),
        ]
        .into_iter()
        .find(|(direction, _)| {
            self.window_manager.find_window_in_direction(*direction) == Some(index)
        })
        .and_then(|(_, id)| self.guide.catalog.command(id)?.shortcuts.first().cloned())
    }
}

/// Commands that make no sense in a terminal. Without a named window they go to a file.
pub(super) fn acts_on_text(id: &str, effect: Option<Effect>) -> bool {
    matches!(effect, Some(Effect::Edits | Effect::Moves))
        || ["file.save", "file.reload", "file.save_and_quit"].contains(&id)
        || (effect == Some(Effect::Opens) && id.starts_with("lsp."))
}
