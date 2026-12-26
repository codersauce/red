//! A request from the question to the end of its answer.
//!
//! The answer arrives as steps. They wait in one queue, because each can depend on what
//! the one before it did.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use super::{drawing::Pointer, keys::Away, places::Places, refused, CLOSE, CLOSE_OTHERS};
use crate::{
    command_palette::Effect,
    editor::{
        render_buffer::RenderBuffer, shared_terminals::replace_mentions,
        terminal_windows::default_shell, Action, Editor, Mode, PluginRequest,
    },
    guide::{
        reach::{Command, FOCUS, GO_TO, NEW_TERMINAL},
        script::{Script, Step},
        sight,
        voice::{Choice, Heard, Say, Voice},
        NAME,
    },
    log,
    plugin::Runtime,
    ui::guide::{Exchange, Fact, Phase},
};

/// Longer sessions get slower. A fresh one starts between two requests.
pub(super) const TURNS_PER_SESSION: u32 = 12;
/// An unused session ends after this time with the layer closed.
const KEEP_WARM: Duration = Duration::from_secs(600);
const REMEMBERED_EXCHANGES: usize = 6;
/// A model that repeats itself must not fill the screen or start a shell each time.
const MOST_STEPS: usize = 20;
const MOST_TERMINALS: usize = 3;

/// The model behind the layer, and what was said so far.
#[derive(Default)]
pub(super) struct Session {
    pub(super) voice: Option<Voice>,
    /// How many questions this voice was asked.
    turns: u32,
    /// The model could not be reached. The next question or opening tries again.
    lost: bool,
    closed_at: Option<Instant>,
    /// Questions and answers, also those that an earlier voice heard.
    conversation: VecDeque<(String, String)>,
    /// What red did since the model last heard of it.
    last_effect: Option<String>,
}

impl Session {
    pub(super) fn layer_opened(&mut self) {
        self.lost = false;
        self.closed_at = None;
    }

    pub(super) fn layer_closed(&mut self) {
        self.closed_at = Some(Instant::now());
    }
}

/// The request that is being answered, or the last one.
#[derive(Default)]
pub(super) struct Request {
    pub(super) turn: u64,
    /// `None` when its answer is complete.
    running: Option<Running>,
    /// Steps that are not carried out yet: one before them has no result so far, or the
    /// user is busy in the editor.
    queue: VecDeque<Step>,
    /// How many steps this answer had so far, and how many of them opened a terminal.
    steps: (usize, usize),
    offers: Vec<Command>,
    pub(super) so_far: SoFar,
    /// An arrow or offer that red could not read. The rest of the answer can do without.
    unread: Option<String>,
    /// The model had its second try.
    pub(super) asked_again: bool,
}

impl Request {
    pub(super) fn is_running(&self) -> bool {
        self.running.is_some()
    }
}

/// The answer as it arrives.
#[derive(Default)]
struct Running {
    script: Script,
    ended: bool,
}

/// What the steps so far mean for the next one. More than one of these can be true.
#[derive(Default)]
pub(super) struct SoFar {
    /// A step did not work, so later ones must not edit: they would hit another place.
    pub(super) broken: bool,
    /// A step went to a pane that shows no file. An edit has to say where then.
    pub(super) off_file: bool,
    /// This request opened a menu. Which file or place comes next is the user's choice.
    pub(super) chooses: bool,
}

impl Editor {
    pub(super) fn stop_guide(&mut self) {
        self.drop_question();
        self.guide.request.queue.clear();
        self.guide.search = None;
        self.guide.late = None;
        if self.guide.request.running.take().is_some() {
            if let Some(voice) = &self.guide.session.voice {
                voice.say(Say::Stop);
            }
            self.guide.layer.exchange.phase = Phase::Stopped;
            self.guide.dirty = true;
        }
    }

    /// Has a voice ready before the first question is typed, and lets it go when the
    /// layer was closed for long.
    pub(super) fn keep_guide_voice(&mut self, runtime: &Runtime) {
        let session = &mut self.guide.session;
        if session.turns >= TURNS_PER_SESSION && !self.guide.request.is_running() {
            session.voice = None;
        }
        let needs_voice = session.voice.is_none() && !session.lost;
        if self.guide.open && needs_voice && !self.config.disable_ai {
            self.start_guide_voice(runtime);
        }
        let session = &mut self.guide.session;
        if session.closed_at.is_some_and(|at| at.elapsed() > KEEP_WARM) {
            session.voice = None;
            session.closed_at = None;
        }
    }

    fn start_guide_voice(&mut self, runtime: &Runtime) {
        self.guide.session.lost = false;
        self.refresh_guide_catalog(runtime);
        self.guide.session.turns = 0;
        self.guide.session.voice = Some(Voice::start(
            Choice::new(&self.config.agent),
            sight::briefing(&self.guide.catalog),
        ));
    }

    pub(super) fn ask_guide(&mut self, question: String, runtime: &Runtime) {
        self.stop_guide();
        self.settle_lasting();
        self.guide.arrows.clear();
        self.guide.request = Request {
            turn: self.guide.request.turn,
            ..Request::default()
        };
        self.guide.places = Places::default();
        self.trust_places();
        self.guide.layer.exchange = Exchange {
            asked: question.clone(),
            phase: Phase::Waiting,
            ..Exchange::default()
        };
        self.guide.layer.asked_at = Some(Instant::now());
        if self.config.disable_ai {
            self.guide.layer.exchange.phase =
                Phase::Failed("AI is turned off in the settings (disable_ai).".into());
            return;
        }
        let mut last = self.guide.session.last_effect.take();
        if self.guide.session.turns == 0 {
            // A new session knows nothing of what was said before.
            if let Some((asked, answered)) = self.guide.session.conversation.back() {
                let effect = last.unwrap_or_default();
                last = Some(format!(
                    "Before this, the user said {asked:?} and you answered {answered:?}. {effect}"
                ));
            }
        }
        let text = sight::request(&question, &self.guide_told_sight(), last.as_deref());
        self.guide.request.turn += 1;
        let ask = |turn| Say::Ask {
            turn,
            text: text.clone(),
        };
        let turn = self.guide.request.turn;
        if !self
            .guide
            .session
            .voice
            .as_ref()
            .is_some_and(|voice| voice.say(ask(turn)))
        {
            self.start_guide_voice(runtime);
            if let Some(voice) = &self.guide.session.voice {
                voice.say(ask(turn));
            }
        }
        self.guide.session.turns += 1;
        self.guide.request.running = Some(Running::default());
    }

    /// Lets the model try once more, if nothing came of its answer so far. The user only
    /// waits a little longer. Returns whether it was asked.
    fn ask_guide_again(&mut self, problem: &str) -> bool {
        let exchange = &self.guide.layer.exchange;
        let untouched = exchange.facts.is_empty()
            && exchange.offers.is_empty()
            && !exchange.agent_offered
            && self.guide.arrows.is_empty()
            && !self.guide.consent.is_wanted();
        let request = &self.guide.request;
        let (Some(running), Some(voice)) = (&request.running, &self.guide.session.voice) else {
            return false;
        };
        if request.asked_again || !untouched {
            return false;
        }
        // A new number, so that the rest of the first answer does not count.
        let turn = request.turn + 1;
        if !running.ended {
            voice.say(Say::Stop);
        }
        let text = sight::once_more(&exchange.asked, problem);
        if !voice.say(Say::Ask { turn, text }) {
            return false;
        }
        log!("guide: asking once more: {problem}");
        self.guide.session.turns += 1;
        self.guide.request = Request {
            turn,
            running: Some(Running::default()),
            asked_again: true,
            ..Request::default()
        };
        self.guide.layer.exchange.answer.clear();
        self.guide.layer.exchange.phase = Phase::Waiting;
        self.guide.dirty = true;
        true
    }

    /// The user pressed `u`. What is left of a running answer does not count any more.
    pub(super) async fn undo_by_key(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        if self.guide.request.is_running() {
            self.stop_guide();
            self.guide.layer.exchange.phase = Phase::Idle;
        }
        let fact = self.undo_guide(buffer, runtime).await?;
        self.guide.session.last_effect = Some(self.without_secret_names(&fact.for_model()));
        let exchange = &mut self.guide.layer.exchange;
        exchange.answer.clear();
        exchange.offers.clear();
        exchange.facts = vec![fact];
        self.guide.request.offers.clear();
        self.guide.arrows.clear();
        Ok(())
    }

    /// The user chose one of the offers. It belongs to the same request, so `u` takes
    /// back both. An offer that is still searching gives way to it.
    pub(super) async fn take_offer(
        &mut self,
        index: usize,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let Some(command) = self.guide.request.offers.get(index).cloned() else {
            return Ok(());
        };
        self.guide.request.queue.clear();
        self.guide.search = None;
        self.guide.arrows.clear();
        self.guide.request.so_far = SoFar::default();
        self.trust_places();
        self.settle_lasting();
        let exchange = &mut self.guide.layer.exchange;
        exchange.answer.clear();
        exchange.facts.clear();
        self.do_for_guide(command, buffer, runtime).await?;
        self.note_effects();
        Ok(())
    }

    pub(super) async fn hear_guide(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        while let Some(heard) = self.guide.session.voice.as_mut().and_then(Voice::poll) {
            match heard {
                Heard::Ready(model) => {
                    log!("guide: ready with {model}");
                }
                Heard::Text { turn, text } if turn == self.guide.request.turn => {
                    let Some(running) = &mut self.guide.request.running else {
                        continue;
                    };
                    let steps = running.script.push(&text);
                    self.follow_guide(steps, buffer, runtime).await?;
                }
                Heard::Done { turn } if turn == self.guide.request.turn => {
                    let Some(running) = &mut self.guide.request.running else {
                        continue;
                    };
                    let steps = running.script.finish();
                    running.ended = true;
                    self.follow_guide(steps, buffer, runtime).await?;
                }
                Heard::Text { .. } | Heard::Done { .. } => {}
                Heard::Lost(message) => {
                    log!("guide: session lost: {message}");
                    self.guide.session.voice = None;
                    self.guide.session.lost = true;
                    self.guide.dirty = true;
                    let answering = self.guide.request.running.take().is_some();
                    if answering {
                        // Half an answer is nothing to agree to.
                        self.drop_held_steps();
                        self.guide.request.queue.clear();
                        self.guide.search = None;
                    }
                    if answering || self.guide.layer.exchange.asked.is_empty() {
                        self.guide.layer.exchange.phase = Phase::Failed(message);
                    }
                    // Not in a loop: the next question starts a new session.
                    break;
                }
            }
        }
        Ok(())
    }

    async fn follow_guide(
        &mut self,
        steps: Vec<Step>,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        for step in steps {
            let (all, terminals) = &mut self.guide.request.steps;
            *all += 1;
            let opens = matches!(&step, Step::Do(command) if command.id == NEW_TERMINAL);
            *terminals += usize::from(opens);
            if *all > MOST_STEPS || *terminals > MOST_TERMINALS {
                if *all <= MOST_STEPS + 1 {
                    // The rest of this answer does not count.
                    *all = MOST_STEPS + 2;
                    self.guide.request.queue.push_back(Step::TooMany);
                }
                break;
            }
            self.guide.request.queue.push_back(step);
        }
        self.continue_guide(buffer, runtime).await
    }

    /// Carries out the steps that are complete and shows the text so far.
    pub(super) async fn continue_guide(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let note = self.carry_out_steps(buffer, runtime).await?;
        let writing = self.guide.consent.is_wanted()
            && !self.guide.request.is_running()
            && self.guide.layer.has_text();
        let note = note.or(writing.then_some("I'll ask you first, when this line is empty."));
        if self.guide.layer.exchange.note != note {
            self.guide.layer.exchange.note = note;
            self.guide.dirty = true;
        }
        self.show_answer(buffer);
        Ok(())
    }

    /// Stops at a step whose result is not there yet, because the next one can depend on
    /// it. Returns what the user may want to know about the wait.
    async fn carry_out_steps(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<Option<&'static str>> {
        loop {
            self.look_for_late_result();
            if self.guide.late.is_some() {
                return Ok(None);
            }
            if self.look_for_search_result().await {
                return Ok(Some("looking through the project…"));
            }
            let left = !self.guide.request.queue.is_empty() || self.guide.consent.has_steps();
            if left && self.guide.keys.away == Some(Away::Editor) {
                // The user's next key must not go to another mode, line or window.
                return Ok(Some("I'll go on when you are back."));
            }
            if left && self.guide.keys.may_undo() {
                // A step now could need an answer or a result that the undo would miss.
                return Ok(None);
            }
            if let Some(held) = self.guide.consent.next_approved() {
                self.guide.dirty = true;
                self.do_approved(held, buffer, runtime).await?;
            } else if let Some(step) = self.guide.request.queue.pop_front() {
                self.guide.dirty = true;
                self.carry_out(step, buffer, runtime).await?;
            } else {
                // The step that wanted it can have ended without it.
                self.guide.search = None;
                return Ok(None);
            }
        }
    }

    async fn carry_out(
        &mut self,
        step: Step,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        match step {
            Step::Do(command) => {
                self.do_for_guide(command, buffer, runtime).await?;
                if !self.guide.request.is_running() {
                    // The rest of an offer that had to wait.
                    self.note_effects();
                }
            }
            Step::Undo => {
                let fact = self.undo_guide(buffer, runtime).await?;
                self.guide.request.so_far.broken |= !fact.done;
                self.note_guide_fact(fact);
            }
            Step::Point { target, label } => {
                let pointer = Pointer::new(target, label, self.guide.arrows.last());
                self.guide.arrows.push(pointer);
            }
            Step::Offer { command, .. } if self.guide.request.offers.contains(&command) => {}
            Step::Offer { command, .. }
                if !self.knows(&command) && self.ask_guide_again(&unknown(&command)) => {}
            Step::Offer { command, label } => self.offer_step(command, label),
            Step::HandOver(_) => self.guide.layer.exchange.agent_offered = true,
            Step::TooMany => {
                log!("guide: too many steps in one answer");
                self.guide.request.so_far.broken = true;
                self.drop_held_steps();
                self.note_guide_fact(refused("Stopped: too many steps at once"));
            }
            Step::Refused { why, acts } => {
                log!("guide: refused {why}");
                let problem = format!("Red could not read this step: {why}.");
                if !acts {
                    self.guide.request.unread = Some(problem);
                } else if !self.ask_guide_again(&problem) {
                    self.guide.request.so_far.broken = true;
                    self.note_guide_fact(refused("Red could not read one of the steps"));
                }
            }
        }
        Ok(())
    }

    /// Shows the text as far as it has come, and ends the request with the last step.
    fn show_answer(&mut self, buffer: &RenderBuffer) {
        let Some(running) = &self.guide.request.running else {
            return;
        };
        let (answer, _) = self.guide.catalog.fill_in(running.script.prose());
        let exchange = &mut self.guide.layer.exchange;
        if !answer.is_empty() || !exchange.facts.is_empty() {
            exchange.phase = Phase::Answering;
        }
        if exchange.answer != answer {
            exchange.answer = answer;
            self.guide.dirty = true;
        }
        let settled = self.guide.late.is_none() && self.guide.search.is_none();
        if running.ended && self.guide.request.queue.is_empty() && settled {
            self.finish_guide_turn(buffer);
        }
    }

    /// Runs a command, or holds it back until the user agrees.
    async fn do_for_guide(
        &mut self,
        command: Command,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        if command.id == sight::OWN_COMMAND {
            return Ok(());
        }
        if !self.knows(&command) {
            if self.ask_guide_again(&unknown(&command)) {
                return Ok(());
            }
            self.guide.request.so_far.broken = true;
            self.note_guide_fact(refused("Red has no command for that"));
            return Ok(());
        }
        if let Some(why) = self.why_not_now(&command) {
            self.note_guide_fact(self.not_done(&command, why));
            return Ok(());
        }
        // What comes after a held command has to wait too, to keep the order.
        if self.guide.consent.is_wanted() || self.has_to_ask(&command) {
            self.hold_for_consent(command);
            return Ok(());
        }
        let fact = self.run_guide_command(&command, buffer, runtime).await?;
        if fact.searching {
            // It runs again with what the search finds.
            self.guide.request.queue.push_front(Step::Do(command));
        } else {
            self.note_guide_fact(fact);
        }
        Ok(())
    }

    fn knows(&self, command: &Command) -> bool {
        let own = [FOCUS, GO_TO].contains(&command.id.as_str());
        own || self.guide.catalog.command(&command.id).is_some()
    }

    /// Why a command must not run now: something is to change, and the steps before it
    /// did not lead to a place that is certain.
    pub(super) fn why_not_now(&self, command: &Command) -> Option<&'static str> {
        let id = command.id.as_str();
        let edits = self.guide.catalog.effect(id) == Some(Effect::Edits)
            || ["lsp.rename", "lsp.code_action"].contains(&id);
        let changes = edits || self.has_to_ask(command);
        let closes = [CLOSE, CLOSE_OTHERS].contains(&id);
        let unnamed = command.window.is_none();
        let so_far = &self.guide.request.so_far;
        if so_far.broken && (changes || (closes && unnamed)) {
            Some("not done, because of the step before")
        } else if so_far.chooses && (changes || id == GO_TO) {
            Some("not done. Choose in the menu, then ask again")
        } else if so_far.off_file && edits && unnamed {
            Some("not done, because the focus is not on a file")
        } else {
            None
        }
    }

    /// For the user: a step that was not even tried.
    pub(super) fn not_done(&self, command: &Command, why: &str) -> Fact {
        let entry = self.guide.catalog.command(&command.id);
        let title = entry.map_or("Going there", |entry| &entry.title);
        refused(format!("{title}: {why}"))
    }

    /// Puts a step under one of the number keys.
    pub(super) fn offer_step(&mut self, command: Command, label: String) {
        self.guide.request.offers.push(command);
        self.guide.layer.exchange.offers.push(label);
    }

    /// What the model hears of this request when the next one comes.
    pub(super) fn note_effects(&mut self) {
        let effects: Vec<_> = self
            .guide
            .layer
            .exchange
            .facts
            .iter()
            .map(Fact::for_model)
            .collect();
        self.guide.session.last_effect =
            (!effects.is_empty()).then(|| self.without_secret_names(&effects.join("; ")));
    }

    pub(super) fn note_guide_fact(&mut self, fact: Fact) {
        let still = self.guide.motion.light.still;
        if fact.done && !still && self.preferences.greet_from_guide() {
            // The first thing it ever did for this user.
            self.guide.motion.light.burst(Instant::now());
        }
        self.guide.layer.exchange.facts.push(fact);
    }

    fn finish_guide_turn(&mut self, buffer: &RenderBuffer) {
        // An arrow, an offer or a question can be the whole answer.
        let exchange = &self.guide.layer.exchange;
        let says_something = self.points_at_something(buffer)
            || !exchange.answer.is_empty()
            || !exchange.facts.is_empty()
            || !exchange.offers.is_empty()
            || exchange.agent_offered
            || exchange.asks_first;
        let unread = self.guide.request.unread.take();
        if !says_something && unread.is_some_and(|problem| self.ask_guide_again(&problem)) {
            return;
        }
        let Some(running) = self.guide.request.running.take() else {
            return;
        };
        self.guide.dirty = true;
        let exchange = &mut self.guide.layer.exchange;
        exchange.phase = Phase::Idle;
        if !says_something {
            let (_, invented) = self.guide.catalog.fill_in(running.script.prose());
            exchange.answer = if invented > 0 {
                // All it had to say was a shortcut that does not exist.
                let menu = self.guide.catalog.way("editor.command_palette");
                let menu = menu.map_or("The menu of all commands".into(), |key| format!("`{key}`"));
                format!("I don't know the key for that. {menu} finds commands by name.")
            } else {
                "I have no answer to that. Can you say it another way?".into()
            };
        }
        self.guide
            .session
            .conversation
            .push_back((exchange.asked.clone(), exchange.shown_answer().to_string()));
        if self.guide.session.conversation.len() > REMEMBERED_EXCHANGES {
            self.guide.session.conversation.pop_front();
        }
        self.note_effects();
        if self.guide.consent.is_wanted() {
            self.guide.session.last_effect = Some("Red is asking the user for permission".into());
        }
    }

    /// The user may say `@fish` for the shell that red calls `@shell`.
    fn with_terminal_names(&self, text: &str) -> String {
        let shell = default_shell();
        let shell = shell.rsplit('/').next().unwrap_or_default();
        replace_mentions(text, |name| {
            let means_shell =
                name.eq_ignore_ascii_case(shell) && self.terminals.own_terminal(name).is_none();
            let mut own: Vec<_> = self.terminals.own_terminals().collect();
            own.retain(|pane| pane.is_shell());
            match own.last() {
                Some(pane) if means_shell => pane.name(),
                _ => format!("@{name}"),
            }
        })
    }

    /// What the agent gets as a draft that the user can still change.
    pub(super) fn guide_handover(&self) -> String {
        let mut prompt = format!("I started this in the editor's {NAME} layer:\n\n");
        let exchange = &self.guide.layer.exchange;
        let current = (exchange.asked.clone(), exchange.shown_answer().to_string());
        let mut earlier: Vec<_> = self.guide.session.conversation.iter().collect();
        if earlier.last() == Some(&&current) {
            earlier.pop();
        }
        // A mention lets the agent read that terminal. Only what the user hands over now
        // may do that, not what they or the model said before.
        let quoted = |text: &str| replace_mentions(text, str::to_string);
        for (asked, answered) in earlier {
            prompt.push_str(&format!("Me: {}\n", quoted(asked)));
            if !answered.is_empty() {
                prompt.push_str(&format!("{NAME}: {}\n", quoted(answered)));
            }
        }
        let (asked, answered) = &current;
        prompt.push_str(&format!("Me: {}\n", self.with_terminal_names(asked)));
        if !answered.is_empty() {
            prompt.push_str(&format!("{NAME}: {}\n", quoted(answered)));
        }
        prompt.push_str("\nPlease take it from here. ");
        prompt
    }

    /// Opens the agent window with this conversation as a draft. Sending it is up to
    /// the user.
    pub(super) async fn hand_guide_over(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        self.plugin_registry
            .ensure_command_registered(runtime, "AgentOpen")
            .await;
        if runtime.command_plugin("AgentOpen").is_none() {
            self.guide.layer.exchange.phase =
                Phase::Failed("The agent window is not available.".into());
            return Ok(());
        }
        let prompt = self.guide_handover();
        self.close_guide();
        self.end_typing_for_guide(buffer, runtime).await?;
        if !self.is_normal() {
            self.execute_with_tracking(&Action::EnterMode(Mode::Normal), buffer, runtime, false)
                .await?;
        }
        self.execute_plugin_command(buffer, runtime, "AgentOpen")
            .await?;
        // The pane is created by a request, so the draft has to wait in the same queue.
        runtime.send_request(PluginRequest::Action(Action::StageInlineAssistHandoff {
            request_id: None,
            comment_followup: None,
            prompt,
            expected_draft: None,
        }));
        Ok(())
    }
}

/// For the model: what was wrong with its step.
fn unknown(command: &Command) -> String {
    format!("Red has no command `{}`.", command.id)
}
