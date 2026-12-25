//! Connects the guide layer to the editor.
//!
//! The layer turns keys into wishes, and the assistant turns its answer into steps.
//! Both end up here, in [`Editor::service_guide`], which runs between two inputs and
//! is the only place where the guide changes the editor. It uses red's own commands
//! from the Alt-x table, never simulated keys.

mod commands;
mod consent;
mod drawing;
mod keys;
mod late;
mod motion;
mod places;
mod requests;
mod sight;
mod undo;

use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

use consent::{Held, Unsaved};
use drawing::Pointer;
use keys::{Away, HeldKey, KEY_OR_WORD};
use late::{Late, Search};
use motion::Motion;
use places::{Definition, TextPlace};
use requests::Running;
use undo::Checkpoint;

use crate::{
    editor::{render_buffer::RenderBuffer, Editor},
    guide::{reach::Command, script::Step, sight::Catalog, voice::Voice},
    log,
    plugin::Runtime,
    ui::guide::{Fact, GuideKey, GuideLayer, Phase},
    window::WindowId,
};

/// Streamed text can arrive faster than it is worth painting.
const FRAME: Duration = Duration::from_millis(30);
/// An unused session ends after this time with the layer closed.
const KEEP_WARM: Duration = Duration::from_secs(600);
const CLOSE: &str = "window.close";
const CLOSE_OTHERS: &str = "window.only";

#[derive(Default)]
pub(super) struct GuideState {
    layer: GuideLayer,
    open: bool,
    away: Option<Away>,
    wishes: VecDeque<GuideKey>,
    held_key: Option<HeldKey>,
    /// When the user last typed in the layer.
    typed_at: Option<Instant>,
    voice: Option<Voice>,
    model: String,
    session_turns: u32,
    catalog: Catalog,
    turn: u64,
    running: Option<Running>,
    /// Steps that are not carried out yet: one before them has no result so far, or the
    /// user is busy in the editor.
    queue: VecDeque<Step>,
    /// How many steps this answer had so far, and how many of them opened a terminal.
    steps: (usize, usize),
    offers: Vec<Command>,
    /// Commands that wait for the user's key, in order.
    held: Vec<Held>,
    /// The dialog that asks for that key is open. Each question has a number, so that
    /// an answer can only count for the commands that it was given for.
    asking: Option<u64>,
    questions: u64,
    /// What the last question said, and the unsaved work that existed then.
    said: (String, Vec<Unsaved>),
    /// The user agreed to something that was not true any more, so red asks again.
    outdated: bool,
    /// Commands that the user agreed to.
    approved: VecDeque<Held>,
    /// One of them lasts, so nothing of this request can be taken back.
    lasting: bool,
    search: Option<Search>,
    /// The model could not be reached. The next question or opening tries again.
    lost: bool,
    /// A step did not work, so later ones must not edit: they would hit another place.
    broken: bool,
    /// A step went to a pane that shows no file. An edit has to say where then.
    off_file: bool,
    /// This request opened a menu. Which file or place comes next is the user's choice.
    chooses: bool,
    /// The definition that this request went to last.
    definition: Option<Definition>,
    /// Where the cursor of each window with a file is, as the last step left it. `None`
    /// after someone else moved it or changed the text: then nobody knows which lines
    /// the next edit was meant for, until a step goes to a place again.
    places: HashMap<WindowId, Option<TextPlace>>,
    late: Option<Late>,
    /// Until when a menu that a command asked for may still appear.
    opening: Option<Instant>,
    quit: bool,
    arrows: Vec<Pointer>,
    motion: Motion,
    checkpoint: Option<Checkpoint>,
    last_effect: Option<String>,
    conversation: VecDeque<(String, String)>,
    dirty: bool,
    drawn: Option<Instant>,
    closed_at: Option<Instant>,
}

impl Editor {
    /// Does what the layer and the assistant asked for since the last call.
    pub(super) async fn service_guide(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        if !self.guide.open
            && self.guide.voice.is_none()
            && !self.guide.dirty
            && !self.guide_is_moving()
        {
            return Ok(());
        }
        // Boxed: this future would otherwise enlarge the main loop's.
        if let Err(error) = Box::pin(self.service_guide_now(buffer, runtime)).await {
            // An error here would end the editor, and the user's work with it.
            log!("guide: {error:#}");
            self.stop_guide();
            self.guide.layer.exchange.phase = Phase::Failed(format!("{error:#}"));
            self.guide.dirty = true;
        }
        Ok(())
    }

    /// Whether a command that the user agreed to ended the editor.
    pub(super) fn guide_quits(&mut self) -> bool {
        std::mem::take(&mut self.guide.quit)
    }

    async fn service_guide_now(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let needs_voice = self.guide.voice.is_none() && !self.guide.lost;
        if self.guide.open && needs_voice && !self.config.disable_ai {
            // Started before the first question, so it is ready when that is typed.
            self.start_guide_voice(runtime);
        }
        if self
            .guide
            .closed_at
            .is_some_and(|closed| closed.elapsed() > KEEP_WARM)
        {
            self.guide.voice = None;
            self.guide.closed_at = None;
        }
        if let Some(Away::Menu(mode)) = self.guide.away {
            if !self.menu_is_open() {
                // A menu entry may have started something that needs the keyboard.
                let free = self.mode == mode && !self.has_term();
                self.guide.away = (!free).then_some(Away::Editor);
                self.guide.dirty = true;
            }
        }
        self.watch_guide_menu();
        if let Some(key) = self.guide.held_key.take_if(|key| key.due) {
            self.guide.wishes.push_back(key.wish);
        }
        if let Some(key) = &mut self.guide.held_key {
            key.due = key.pressed.elapsed() >= KEY_OR_WORD;
        }
        while let Some(wish) = self.guide.wishes.pop_front() {
            self.guide.dirty = true;
            match wish {
                GuideKey::Submit(question) => self.ask_guide(question, runtime),
                GuideKey::Undo => {
                    let fact = self.undo_guide(buffer, runtime).await?;
                    self.guide.last_effect = Some(self.without_secret_names(&fact.for_model()));
                    let exchange = &mut self.guide.layer.exchange;
                    exchange.answer.clear();
                    exchange.offers.clear();
                    exchange.facts = vec![fact];
                    self.guide.offers.clear();
                    self.guide.arrows.clear();
                }
                GuideKey::Offer(index) => {
                    let Some(command) = self.guide.offers.get(index).cloned() else {
                        continue;
                    };
                    self.guide.arrows.clear();
                    self.guide.broken = false;
                    self.guide.off_file = false;
                    self.guide.chooses = false;
                    self.guide.places = self.text_places();
                    self.settle_lasting();
                    let exchange = &mut self.guide.layer.exchange;
                    exchange.answer.clear();
                    exchange.facts.clear();
                    self.do_for_guide(command, buffer, runtime).await?;
                    self.guide.last_effect = self.guide_effects();
                }
                GuideKey::HandOver => self.hand_guide_over(buffer, runtime).await?,
                GuideKey::Taken | GuideKey::Close | GuideKey::Stop => {}
            }
        }
        self.hear_guide(buffer, runtime).await?;
        self.continue_guide(buffer, runtime).await?;
        self.ask_for_guide(buffer)?;

        if self.guide_frame_is_due() {
            self.guide.dirty = false;
            self.guide.drawn = Some(Instant::now());
            self.render(buffer)?;
        }
        Ok(())
    }
}

fn refused(text: &str) -> Fact {
    Fact {
        text: text.to_string(),
        ..Fact::default()
    }
}

#[cfg(all(test, unix, feature = "terminal"))]
mod tests;
