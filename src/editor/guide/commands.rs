//! Runs one of red's commands as a step, and finds out what came of it.

use std::{collections::HashSet, time::Instant};

use crossterm::event::Event;

use super::{
    keys::Away,
    late::{Late, LATE},
    refused,
    undo::{latest_change, Jumped, Toggled},
    CLOSE, CLOSE_OTHERS,
};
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
        let earlier = self
            .guide
            .checkpoint
            .take_if(|checkpoint| checkpoint.turn != turn);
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
        if let Some(checkpoint) = &mut self.guide.checkpoint {
            checkpoint.opened.extend(opened);
            checkpoint.changed |= changed;
            let nothing = !checkpoint.changed && checkpoint.toggled.is_empty();
            if nothing && self.guide.late.is_none() && earlier.is_some() {
                self.guide.checkpoint = earlier;
            }
        }
        self.note_guide_windows();
        self.tell_plugins_of_guide(before, runtime).await?;
        // For every command alike, so that none can be forgotten: a step that did not
        // work leaves the next one in a place that the model did not mean.
        let waits = self.guide.late.is_some() || self.guide.search.is_some();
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
            done: false,
            already: false,
            text: format!("{title}: {error:#}"),
            told: Some(title),
            key: None,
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
        let target = match command.window.map(WindowId) {
            Some(id) if self.window_manager.window(id).is_none() => {
                return Ok(refused("That window is not open any more"));
            }
            target => target,
        };
        let before = self.guide_fingerprint();
        let origin = self.current_focus_target();
        let foreign = self.current_dialog.is_some() || self.keyboard_shortcuts.is_some();

        if command.id == FOCUS {
            let id = target.expect("parsing requires a window");
            let key = self.guide_focus_key(id);
            self.focus_target(&FocusTarget::Window(id));
            self.render(buffer)?;
            self.note_guide_windows();
            let name = self.guide_window_name(id);
            let arrived = self.current_focus_target() == Some(FocusTarget::Window(id));
            self.note_guide_place();
            return Ok(if !arrived {
                refused(&format!("The focus cannot go to {name}"))
            } else if self.guide_fingerprint() == before {
                Fact {
                    already: true,
                    ..refused(&format!("The focus is already on {name}"))
                }
            } else {
                Fact {
                    done: true,
                    already: false,
                    text: format!("Focus on {name}"),
                    told: None,
                    key,
                }
            });
        }

        if command.id == GO_TO {
            return self.guide_go_to(command, buffer, runtime).await;
        }

        let Some(entry) = self.guide.catalog.command(&command.id).cloned() else {
            return Ok(refused("That command is not available here"));
        };
        let focus = reach::focus_after(&command.id, entry.effect);
        if focus == FocusAfter::Menu && foreign && !matches!(self.guide.away, Some(Away::Menu(_))) {
            // Another menu would replace it, with what the user typed there.
            return Ok(refused("Close what is open in the editor first"));
        }
        let target = target.or_else(|| {
            acts_on_text(&command.id, entry.effect)
                .then(|| self.guide_file_windows(None).first().map(|(id, _)| *id))
                .flatten()
        });
        let was_deferred = std::mem::replace(&mut self.defer_motion_render, true);
        if reach::takes(&command.id) != Takes::Nothing || command.id == "window.balance" {
            // Window commands act on a focused pane when there is one.
            self.panel_manager.focus_editor();
            if let Some(index) = target.and_then(|id| self.window_manager.window_index(id)) {
                self.set_active_window(index);
            }
        }
        if focus == FocusAfter::Menu {
            self.defer_motion_render = was_deferred;
            return self.open_guide_menu(command, &entry, buffer, runtime).await;
        }
        let window = self.window().id;
        let closing = self.guide_window_name(window);
        let from = self.guide_spot();
        let (acted_on, text) = (from.view.id, latest_change(self.current_buffer()));
        let certain = self.guide.places.get(&window).is_some_and(Option::is_some);
        let action = if entry.effect == Some(Effect::Edits) && !command.whole && !certain {
            self.defer_motion_render = was_deferred;
            return Ok(refused(&format!(
                "{}: not done, because the cursor or the text changed in the meantime",
                entry.title
            )));
        } else if command.whole {
            let Some(lines) = self.defined_lines() else {
                self.defer_motion_render = was_deferred;
                return Ok(refused("Go to a function or type first"));
            };
            let sized = Command {
                cells: Some(lines),
                ..command.clone()
            };
            sized.action(&entry)
        } else {
            match command.action(&entry) {
                // "Comment these lines" means the selected ones.
                Action::ToggleCommentLines(_) if command.cells.is_none() && self.is_visual() => {
                    Action::ToggleCommentSelection
                }
                action => action,
            }
        };
        // Going to the window that it acts on is not yet what the user asked for.
        let untouched = self.guide_fingerprint();
        let place = self.guide_place();
        let earlier_message = self.last_error.take();
        let result = match command.side.filter(|_| command.id == NEW_TERMINAL) {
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
        let focuses = entry.effect == Some(Effect::Focuses);
        let leads = focuses || entry.effect == Some(Effect::Moves);
        let landed = self.current_buffer().id();
        let line = self.buffer_line() + 1;
        let switched_to = self.toggle_state(window, &action);
        if let Some(checkpoint) = &mut self.guide.checkpoint {
            if entry.effect == Some(Effect::Toggles) {
                checkpoint.toggled.push(Toggled {
                    window,
                    action: action.clone(),
                    left: switched_to,
                });
            }
            if matches!(entry.effect, Some(Effect::Moves | Effect::Edits)) {
                match checkpoint.jumped.iter_mut().find(|j| j.window == window) {
                    Some(jump) => jump.landed = landed,
                    None => checkpoint.jumped.push(Jumped {
                        window,
                        from,
                        landed,
                    }),
                }
            }
        }
        let back = focus == FocusAfter::Kept || (focuses && !arrived);
        if let (true, Some(origin)) = (back, &origin) {
            self.focus_target(origin);
        }
        if focuses && ![NEW_TERMINAL, "terminal.toggle"].contains(&command.id.as_str()) {
            self.note_guide_place();
        } else if leads {
            self.guide.request.so_far.off_file = false;
        }
        self.defer_motion_render = was_deferred;
        self.guide.quit |= result?;
        self.render(buffer)?;
        self.note_guide_windows();
        if entry.effect.is_none() {
            // A plugin may open a picker a moment later.
            self.guide.opening = Some(Instant::now() + LATE);
        }

        let changed = self.guide_fingerprint() != before;
        let saves = match command.id.as_str() {
            "file.save" | SAVE_AND_QUIT => Some(vec![acted_on]),
            "file.save_all" => Some(
                self.buffer_manager
                    .iter()
                    .filter(|file| !file.terminal)
                    .map(|file| file.id())
                    .collect(),
            ),
            _ => None,
        };
        let problem = message.as_ref().is_some_and(|(problem, _)| *problem);
        let save_waits = saves
            .as_ref()
            .is_some_and(|files| !problem && self.save_is_pending(files));
        let mut key = entry.shortcuts.first().cloned().or_else(|| {
            let colon = entry.colon.as_ref()?;
            Some(format!(":{}", colon.trim_start_matches(':')))
        });
        let mut title = entry.title.clone();
        if command.id == CLOSE {
            title = format!("{title}: {closing}");
        }
        if let Some(side) = command.side {
            let (place, mover) = match side {
                Direction::Right => ("on the right", Some("window.move_to_right")),
                Direction::Left => ("on the left", Some("window.move_to_left")),
                Direction::Up => ("above", Some("window.move_to_top")),
                Direction::Down => ("below", None),
            };
            title = format!("{title} {place}");
            // With more windows the second key would move it along the whole edge.
            let mover = mover.and_then(|id| self.guide.catalog.way(id));
            key = match (key, mover) {
                (Some(_), Some(_)) if self.window_manager.windows().len() != 2 => None,
                (Some(open), Some(mover)) => Some(format!("{open}, {mover}")),
                (key, _) => key,
            };
        }
        let title = &title;
        let formatted = command.id == FORMAT
            && message
                .as_ref()
                .is_some_and(|(_, text)| text.starts_with(ALREADY_FORMATTED));
        let said = |fallback: &str| {
            let why = message.as_ref().map_or(fallback, |(_, text)| text);
            format!("{title}: {why}")
        };
        let (done, text_shown) = match entry.effect {
            Some(Effect::Moves | Effect::Edits) if acted => {
                let name = self.guide_window_name(window);
                (true, format!("{title}, line {line} of {name}"))
            }
            Some(Effect::Edits) if formatted => (true, said("")),
            Some(Effect::Moves | Effect::Edits)
                if message.is_none()
                    && command.id.starts_with("lsp.")
                    && (command.id != FORMAT || self.is_formatting(acted_on)) =>
            {
                (false, title.clone())
            }
            Some(Effect::Toggles) => (true, title.clone()),
            Some(Effect::Focuses) if arrived => (true, title.clone()),
            Some(Effect::Looks) if changed || command.id.starts_with("debug.") => {
                (true, title.clone())
            }
            // These leave no other trace than the message.
            Some(Effect::Looks) if message.as_ref().is_some_and(|(problem, _)| !problem) => {
                (true, said(""))
            }
            Some(
                Effect::Looks | Effect::Focuses | Effect::Moves | Effect::Edits | Effect::Opens,
            ) => (false, said("nothing to change")),
            Some(Effect::Lasts | Effect::Discards) | None => {
                let unsaved = saves.as_ref().is_some_and(|files| self.has_unsaved(files));
                let stays = matches!(action, Action::Quit(_)) || command.id == SAVE_AND_QUIT;
                let failed = unsaved || (stays && !self.guide.quit) || problem;
                match (&message, failed) {
                    // Formatting before a save can take a moment.
                    _ if save_waits => (false, title.clone()),
                    (_, false) if acts_on_text(&command.id, entry.effect) => {
                        (true, format!("{title}: {}", self.guide_window_name(window)))
                    }
                    (None, false) => (true, title.clone()),
                    _ => (!failed, said("it did not work")),
                }
            }
        };
        // The message can have paths and terminal titles in it. Those stay here.
        let told = message
            .as_ref()
            .filter(|(_, why)| text_shown.ends_with(why.as_str()))
            .map(|_| title.clone());
        if !done && text_shown == *title {
            self.guide.late = Some(Late {
                until: Instant::now() + LATE,
                before: self.late_print(window, acted_on),
                window,
                buffer: acted_on,
                text,
                fact: self.guide.layer.exchange.facts.len(),
                place: matches!(entry.effect, Some(Effect::Moves | Effect::Edits)),
                saves,
                formats: (command.id == FORMAT).then(|| self.last_error.clone()),
                look: self.guide_look(),
            });
        }
        // A link can open in a split while the focus stays where it is.
        self.guide.request.so_far.broken |= done && leads && !arrived;
        Ok(Fact {
            done,
            already: entry.effect == Some(Effect::Looks) && !problem,
            text: text_shown,
            told,
            key,
        })
    }

    async fn open_guide_menu(
        &mut self,
        command: &Command,
        entry: &CommandPaletteEntry,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<Fact> {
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
            self.guide.away = Some(Away::Menu(mode));
        } else {
            self.guide.opening = Some(Instant::now() + LATE);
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
