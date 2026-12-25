//! Steps that need the user's word first: the question, the answer, and whether what
//! the question said is still true.

use std::collections::VecDeque;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

use super::{commands::acts_on_text, keys::Away, refused, CLOSE, CLOSE_OTHERS};
use crate::{
    buffer::BufferId,
    command_palette::{CommandPaletteEntry, Effect},
    editor::{render_buffer::RenderBuffer, Action, Editor, KeyAction, Mode},
    guide::{
        reach::{self, Command, Takes, FOCUS, GO_TO},
        NAME,
    },
    plugin::Runtime,
    ui::{Confirmation, ConfirmationChoice},
    window::{Direction, WindowId},
};

/// They can open the browser.
const LINKS: [&str; 2] = ["editor.follow_link", "editor.follow_link_in_split"];

/// What the user is asked about, and what they agreed to.
#[derive(Default)]
pub(super) struct Consent {
    /// Commands that wait for the user's key, in order.
    held: Vec<Held>,
    /// The dialog that asks for that key is open. Each question has a number, so that
    /// an answer can only count for the commands that it was given for.
    pub(super) asking: Option<u64>,
    questions: u64,
    /// What the last question said, and the unsaved work that existed then.
    said: (String, Vec<Unsaved>),
    /// The user agreed to something that was not true any more, so red asks again.
    outdated: bool,
    /// Commands that the user agreed to.
    approved: VecDeque<Held>,
}

/// A command that waits for the user, with the buffer that its window showed.
pub(super) struct Held {
    command: Command,
    buffer: Option<BufferId>,
}

impl Consent {
    /// Whether a step waits for the user's word.
    pub(super) fn is_wanted(&self) -> bool {
        !self.held.is_empty()
    }

    /// Whether a step waits for the user's word, or for its turn after that.
    pub(super) fn has_steps(&self) -> bool {
        self.is_wanted() || !self.approved.is_empty()
    }

    pub(super) fn next_approved(&mut self) -> Option<Held> {
        self.approved.pop_front()
    }
}

/// How much a command deserves a look before the user agrees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Weight {
    Harmless,
    Lasts,
    /// A plugin's command does not say what it changes.
    Unknown,
    Discards,
    /// There is unsaved work that it throws away now.
    Loses,
}

/// One command in a question.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Asked {
    title: String,
    line: String,
    notes: Vec<String>,
    weight: Weight,
}

/// A buffer with changes that are not on disk: its id, revision and name.
type Unsaved = (BufferId, u64, String);

impl Editor {
    /// Keeps a step until the user agrees, and with it what comes after such a step.
    pub(super) fn hold_for_consent(&mut self, mut command: Command) {
        if command.window.is_none() {
            command.window = self.window_after_held(&command).map(|id| id.0);
        }
        let buffer = self.buffer_in(command.window);
        self.guide.consent.held.push(Held { command, buffer });
        self.guide.layer.exchange.asks_first = true;
    }

    /// Forgets what the user has not agreed to yet.
    pub(super) fn drop_held_steps(&mut self) {
        self.guide.consent.held.clear();
        self.guide.layer.exchange.asks_first = false;
    }

    /// Forgets everything that needed the user's word, also an open question.
    pub(super) fn drop_question(&mut self) {
        self.drop_held_steps();
        self.guide.consent.outdated = false;
        self.guide.consent.approved.clear();
        if self.guide.consent.asking.take().is_some() {
            // Its commands are gone, so there is nothing left to agree to.
            self.current_dialog = None;
        }
    }

    /// The window that a step acts on when the held ones have run. The focus can move
    /// before the user answers. After some steps, only running them shows where this one
    /// acts.
    fn window_after_held(&self, command: &Command) -> Option<WindowId> {
        let on_text = acts_on_text(&command.id, self.guide.catalog.effect(&command.id));
        if self.held_steps_lead_elsewhere() {
            self.focus_after_held()
                .filter(|id| !on_text || self.shows_file(*id))
        } else if on_text {
            self.guide_file_windows(None).first().map(|(id, _)| *id)
        } else {
            self.window_manager.active_stable_window_id()
        }
    }

    fn held_steps_lead_elsewhere(&self) -> bool {
        self.guide.consent.held.iter().any(|held| {
            let id = &held.command.id;
            reach::leads_elsewhere(id, self.guide.catalog.effect(id))
        })
    }

    /// The window that the held steps go to, if that is certain before they run. Then
    /// the question can name it, and what runs in it.
    fn focus_after_held(&self) -> Option<WindowId> {
        let mut at = self.window_manager.active_stable_window_id()?;
        for held in &self.guide.consent.held {
            let id = held.command.id.as_str();
            let side = match id {
                "window.left" => Direction::Left,
                "window.right" => Direction::Right,
                "window.up" => Direction::Up,
                "window.down" => Direction::Down,
                FOCUS => {
                    at = WindowId(held.command.window?);
                    continue;
                }
                _ => {
                    let entry = self.guide.catalog.command(id);
                    let effect = entry.and_then(|entry| entry.effect);
                    let lays_out = entry.is_some_and(|entry| entry.category == "Window");
                    if lays_out || reach::leads_elsewhere(id, effect) {
                        return None;
                    }
                    continue;
                }
            };
            // From another window this shows only later, and the same key can also go to
            // a side pane.
            let from = held.command.window.map_or(at, WindowId);
            let active = self.window_manager.active_stable_window_id();
            if Some(from) != active || self.panel_manager.any_visible() {
                return None;
            }
            let index = self.window_manager.find_window_in_direction(side)?;
            at = self.window_manager.windows().get(index)?.id;
        }
        Some(at)
    }

    /// Asks once for everything that a request holds back.
    pub(super) fn ask_for_guide(&mut self, buffer: &mut RenderBuffer) -> anyhow::Result<()> {
        let covered = self.current_dialog.is_some()
            || self.keyboard_shortcuts.is_some()
            || matches!(self.guide.keys.away, Some(Away::Menu(_)));
        if self.guide.consent.asking.is_some() {
            if !covered {
                // Closed without an answer, for example with the guide's own key.
                self.decline_for_guide();
            }
            return Ok(());
        }
        if self.guide.consent.held.is_empty()
            || self.guide.request.is_running()
            || covered
            || self.is_being_typed()
        {
            return Ok(());
        }
        let asked: Vec<Asked> = self
            .guide
            .consent
            .held
            .iter()
            .map(|held| self.what_it_asks(&held.command))
            .collect();
        let mut text = question_text(&asked);
        self.guide.consent.said = (text.clone(), self.unsaved(None));
        if std::mem::take(&mut self.guide.consent.outdated) {
            text = format!("This has changed since you were asked.\n\n{text}");
        }
        let loses = asked.iter().any(|one| one.weight == Weight::Loses);
        // A letter is quick, and right for what does no harm.
        let letter = asked.iter().all(|one| one.weight < Weight::Unknown);
        let accept = match asked.as_slice() {
            [one] => one.title.clone(),
            _ => "Do all of this".to_string(),
        };
        self.guide.consent.questions += 1;
        let question = self.guide.consent.questions;
        let answer = |accepted| Action::GuideAnswer { question, accepted };
        let mut dialog = Confirmation::new_choices(
            self,
            NAME,
            text,
            vec![
                ConfirmationChoice::new("Not now", Some('n'), answer(false)),
                ConfirmationChoice::new(accept, letter.then_some('y'), answer(true)),
            ],
            0,
            0,
        )
        .must_be_read();
        if loses {
            dialog = dialog.destructive();
        }
        if !letter {
            // What a letter cannot accept, pasted keys must not accept either.
            dialog = dialog.needs_a_pause();
        }
        self.current_dialog = Some(Box::new(dialog));
        self.guide.consent.asking = Some(question);
        self.guide.keys.away = Some(Away::Menu(self.mode));
        self.render(buffer)
    }

    /// What the question says about one command.
    fn what_it_asks(&self, command: &Command) -> Asked {
        let window = command.window.map(WindowId);
        let name = window.map(|id| self.guide_window_name(id));
        let Some(entry) = self.guide.catalog.command(&command.id) else {
            let place = command.topic.clone().or(name).unwrap_or_default();
            let line = place.parse::<usize>().is_ok();
            let title = format!("Go to {}{place}", if line { "line " } else { "" });
            return Asked {
                line: title.clone(),
                title,
                notes: Vec::new(),
                weight: Weight::Harmless,
            };
        };
        let (weight, notes) = self.risks_of(command, entry);
        Asked {
            title: entry.title.clone(),
            line: line_about(command, entry, name),
            notes,
            weight,
        }
    }

    /// What the user should know before they agree, and how serious it is.
    fn risks_of(&self, command: &Command, entry: &CommandPaletteEntry) -> (Weight, Vec<String>) {
        let mut notes = Vec::new();
        let running = self.busy_terminals_closed_by(command);
        if !running.is_empty() {
            let back = self.guide.catalog.way("terminal.toggle");
            notes.push(format!(
                "Still running: {}. It goes on in the background, and {} brings it back.",
                running.join(", "),
                back.unwrap_or_else(|| ":terminal".into()),
            ));
        }
        if command.id == CLOSE_OTHERS && self.panel_manager.any_visible() {
            notes.push("The side panes close too, and u can't reopen those.".into());
        }
        if LINKS.contains(&command.id.as_str()) {
            notes.push(match self.link_can_leave(command) {
                Some(true) => "This link opens outside of red.".into(),
                _ => "This link may open outside of red.".into(),
            });
        }
        let weight = match entry.effect {
            Some(Effect::Discards) => {
                let lost: Vec<_> = self.lost_by(command).into_iter().map(|one| one.2).collect();
                if lost.is_empty() {
                    Weight::Discards
                } else {
                    notes.push(format!("Unsaved changes are lost: {}", lost.join(", ")));
                    Weight::Loses
                }
            }
            Some(Effect::Lasts) => Weight::Lasts,
            Some(_) => Weight::Harmless,
            None => {
                notes.push(format!(
                    "{} This comes from a plugin, so u may not take it back.",
                    entry.description
                ));
                Weight::Unknown
            }
        };
        (weight, notes)
    }

    /// Buffers with changes that are not on disk.
    fn unsaved(&self, only: Option<WindowId>) -> Vec<Unsaved> {
        let only = only
            .and_then(|id| self.window_manager.window(id))
            .map(|window| window.buffer_index);
        self.buffer_manager
            .iter()
            .enumerate()
            .filter(|(index, buffer)| {
                buffer.is_dirty() && !buffer.terminal && only.is_none_or(|only| only == *index)
            })
            .map(|(_, buffer)| {
                let name = buffer.name();
                let name = name.rsplit('/').next().unwrap_or(name).to_string();
                (buffer.id(), buffer.revision(), name)
            })
            .collect()
    }

    /// The unsaved work that a command throws away.
    fn lost_by(&self, command: &Command) -> Vec<Unsaved> {
        let entry = self.guide.catalog.command(&command.id);
        let Some(entry) = entry.filter(|entry| entry.effect == Some(Effect::Discards)) else {
            return Vec::new();
        };
        let window = command.window.map(WindowId);
        self.unsaved(window.filter(|_| names_its_window(entry)))
    }

    /// Whether a command throws away something that did not exist when the user was asked.
    fn loses_something_new(&self, command: &Command) -> bool {
        let known = &self.guide.consent.said.1;
        self.lost_by(command).iter().any(|one| !known.contains(one))
    }

    /// A language server or an agent can change a file while the question is open.
    fn question_is_outdated(&self) -> bool {
        let held = &self.guide.consent.held;
        let asked: Vec<_> = held
            .iter()
            .map(|held| self.what_it_asks(&held.command))
            .collect();
        question_text(&asked) != self.guide.consent.said.0
            || held
                .iter()
                .any(|held| self.loses_something_new(&held.command))
    }

    fn decline_for_guide(&mut self) {
        self.guide.consent.asking = None;
        let held = std::mem::take(&mut self.guide.consent.held);
        self.note_skipped(held);
        self.note_effects();
        self.guide.dirty = true;
    }

    /// Says which commands did not run.
    fn note_skipped(&mut self, held: impl IntoIterator<Item = Held>) {
        let titles: Vec<_> = held
            .into_iter()
            .filter_map(|held| {
                let entry = self.guide.catalog.command(&held.command.id)?;
                Some(entry.title.clone())
            })
            .collect();
        if !titles.is_empty() {
            self.note_guide_fact(refused(format!("Not done: {}", titles.join(", "))));
        }
    }

    /// The user's answer in the dialog. Returns whether the editor quits.
    pub(in crate::editor) async fn answer_for_guide(
        &mut self,
        question: u64,
        accepted: bool,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<bool> {
        if self.guide.consent.asking != Some(question) {
            return Ok(false);
        }
        if !accepted {
            self.decline_for_guide();
            return Ok(false);
        }
        if self.question_is_outdated() {
            self.guide.consent.asking = None;
            self.guide.keys.away = None;
            self.guide.consent.outdated = true;
            self.guide.dirty = true;
            return Ok(false);
        }
        self.guide.consent.asking = None;
        self.guide.quit = false;
        // The dialog is closed, and the layer has the keyboard again.
        self.guide.keys.away = None;
        // What the assistant wrote was written before any of this happened.
        self.guide.layer.exchange.answer.clear();
        self.guide.layer.exchange.asks_first = false;
        self.guide.consent.approved = std::mem::take(&mut self.guide.consent.held).into();
        self.continue_guide(buffer, runtime).await?;
        self.guide.dirty = true;
        Ok(self.guide_quits())
    }

    /// Runs the next command that the user agreed to. One that did not work, such as a
    /// failed save, keeps the others from running.
    pub(super) async fn do_approved(
        &mut self,
        held: Held,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let command = &held.command;
        if !self.guide.request.so_far.broken {
            if let Some(why) = self.why_not_now(command) {
                self.guide.request.so_far.broken = true;
                self.note_guide_fact(self.not_done(command, why));
                self.skip_approved(None);
                return Ok(());
            }
            if self.buffer_in(command.window) != held.buffer {
                self.guide.request.so_far.broken = true;
                self.note_guide_fact(refused("That window shows something else now"));
            }
        }
        if self.guide.request.so_far.broken {
            self.skip_approved(Some(held));
            return Ok(());
        }
        // Only now it shows which window that is, and that something runs there.
        let surprise = command.window.is_none()
            && [CLOSE, CLOSE_OTHERS].contains(&command.id.as_str())
            && !self.busy_terminals_closed_by(command).is_empty();
        // A file can also get its changes while the steps before are running.
        if surprise || self.loses_something_new(command) {
            self.ask_again(held, surprise);
            return Ok(());
        }
        self.run_approved(held, buffer, runtime).await
    }

    /// Something went wrong, so the rest of what the user agreed to does not run.
    fn skip_approved(&mut self, first: Option<Held>) {
        let rest = std::mem::take(&mut self.guide.consent.approved);
        self.note_skipped(first.into_iter().chain(rest));
        self.note_effects();
    }

    /// The question did not say everything about this step, so it comes again, with all
    /// steps that are left.
    fn ask_again(&mut self, mut held: Held, names_window: bool) {
        if names_window {
            let window = self.window_manager.active_stable_window_id();
            held.command.window = window.map(|id| id.0);
            held.buffer = self.buffer_in(held.command.window);
        }
        self.guide.consent.held = std::iter::once(held)
            .chain(std::mem::take(&mut self.guide.consent.approved))
            .collect();
        self.guide.consent.outdated = true;
        self.guide.layer.exchange.asks_first = true;
    }

    async fn run_approved(
        &mut self,
        held: Held,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let command = &held.command;
        let effect = self.guide.catalog.effect(&command.id);
        self.guide.undo.lasting |= reach::asks_first(effect) || command.id == CLOSE_OTHERS;
        let before = self.unsaved(None);
        let fact = self.run_guide_command(command, buffer, runtime).await?;
        // The user agreed to this step, so they know what it changed. But not what
        // someone else had changed in the same file before it.
        let mut own = self.unsaved(None);
        let known = &mut self.guide.consent.said.1;
        own.retain(|now| {
            let old = before.iter().find(|old| old.0 == now.0);
            old.is_none_or(|old| old != now && known.contains(old))
        });
        known.extend(own);
        if self.guide.search.is_some() {
            self.guide.consent.approved.push_front(held);
            return Ok(());
        }
        self.note_guide_fact(fact);
        if self.guide.quit {
            self.guide.consent.approved.clear();
        }
        self.note_effects();
        Ok(())
    }

    /// Whether a step needs the user's word.
    pub(super) fn has_to_ask(&self, command: &Command) -> bool {
        let own = [FOCUS, GO_TO].contains(&command.id.as_str());
        let effect = self.guide.catalog.effect(&command.id);
        !own && (reach::asks_first(effect) || self.needs_consent(command))
    }

    /// Whether Enter in the open menu of commands runs one that Flare asks about.
    pub(super) fn enter_would_need_consent(&mut self) -> bool {
        let enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        // This only says what the key stands for.
        let Some(KeyAction::Multiple(actions)) = self
            .current_dialog
            .as_mut()
            .and_then(|menu| menu.handle_event(&enter))
        else {
            return false;
        };
        actions.iter().any(|action| {
            if matches!(
                action,
                Action::CloseDialog | Action::RecordPickerHistory { .. }
            ) {
                return false;
            }
            let entry = self.guide.catalog.commands.iter();
            let Some(entry) = entry.into_iter().find(|entry| entry.action == *action) else {
                return true;
            };
            reach::asks_first(entry.effect)
                || reach::parse(&entry.id).is_ok_and(|command| self.needs_consent(&command))
        })
    }

    /// Running programs in the windows that a command would close.
    fn busy_terminals_closed_by(&self, command: &Command) -> Vec<String> {
        let target = command
            .window
            .map(WindowId)
            .or_else(|| self.window_manager.active_stable_window_id());
        let closes = |window: WindowId| match command.id.as_str() {
            CLOSE => Some(window) == target,
            CLOSE_OTHERS => Some(window) != target,
            _ => false,
        };
        let shown = self.shown_buffers();
        let stays = |buffer| {
            shown
                .iter()
                .any(|(window, other)| *other == buffer && !closes(*window))
        };
        let mut ids: Vec<BufferId> = Vec::new();
        for (window, buffer) in &shown {
            if closes(*window) && !stays(*buffer) && !ids.contains(buffer) {
                ids.push(*buffer);
            }
        }
        ids.into_iter()
            .filter_map(|id| self.busy_terminal_name(id))
            .collect()
    }

    /// What depends on the moment: a window that closes with something the user could
    /// miss, or a link to somewhere else.
    fn needs_consent(&self, command: &Command) -> bool {
        (LINKS.contains(&command.id.as_str()) && self.link_can_leave(command) != Some(false))
            || !self.busy_terminals_closed_by(command).is_empty()
            || (command.id == CLOSE_OTHERS && self.panel_manager.any_visible())
    }

    /// Whether the link that a command would follow leads out of the editor. `None` if
    /// that shows only once red has gone to its window and to Normal mode.
    fn link_can_leave(&self, command: &Command) -> Option<bool> {
        let here = self.window_manager.active_stable_window_id();
        let named = command.window.map(WindowId);
        let target = named.or_else(|| self.guide_file_windows(None).first().map(|(id, _)| *id));
        (self.mode == Mode::Normal && target == here).then(|| self.link_leaves_editor())
    }
}

/// The whole question: the most serious command first, then everything in order.
fn question_text(asked: &[Asked]) -> String {
    let full = |one: &Asked| {
        let mut lines = vec![one.line.clone()];
        lines.extend(one.notes.iter().cloned());
        lines.join("\n")
    };
    if let [one] = asked {
        return full(one);
    }
    let most = asked.iter().map(|one| one.weight).max();
    let worst = asked.iter().find(|one| Some(one.weight) == most);
    let mut text = worst.map(full).unwrap_or_default();
    text.push_str("\n\nEverything, in this order:");
    let mut number = 0;
    for same in asked.chunk_by(|a, b| a == b) {
        number += 1;
        text.push_str(&format!("\n{number}. {}", same[0].line));
        if same.len() > 1 {
            text.push_str(&format!(" ({} times)", same.len()));
        }
        if Some(&same[0]) != worst {
            for note in &same[0].notes {
                text.push_str(&format!("\n   {note}"));
            }
        }
    }
    text
}

/// A command as the question lists it, with where it acts and on how much.
fn line_about(command: &Command, entry: &CommandPaletteEntry, window: Option<String>) -> String {
    let place = if let Some(name) = window.filter(|_| names_its_window(entry)) {
        Some(name)
    } else if command.window.is_some() {
        None
    } else if acts_on_text(&command.id, entry.effect) {
        Some("in the file that it goes to".into())
    } else if command.id == CLOSE {
        Some("the one that it goes to".into())
    } else {
        None
    };
    let unit = match reach::takes(&command.id) {
        Takes::Cells => "cell",
        _ => "line",
    };
    let amount = match command.cells {
        Some(1) => Some(format!("1 {unit}")),
        Some(count) => Some(format!("{count} {unit}s")),
        None => command.whole.then(|| "all of its lines".to_string()),
    };
    let details: Vec<_> = place.into_iter().chain(amount).collect();
    if details.is_empty() {
        entry.title.clone()
    } else {
        format!("{}: {}", entry.title, details.join(", "))
    }
}

/// Whether a question about this command says which window or file it is for.
fn names_its_window(entry: &CommandPaletteEntry) -> bool {
    ["Window", "Buffer"].contains(&entry.category.as_str()) || acts_on_text(&entry.id, entry.effect)
}
