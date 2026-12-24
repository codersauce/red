//! Commands the agent runs, shown live in Follow.
//!
//! The agent's own shell only reports output, which Red draws in a terminal screen that
//! has no program behind it. Commands from [`super::agent_terminals`] have a terminal of
//! their own. Those get a split beside the user's file, and this borrows a view of one
//! only while it has no window. Like the edit preview, this borrows a window with a file
//! while the Agent pane has the keyboard, and leaves the user's file, viewport and focus
//! alone.

use super::*;
use crate::{
    agent_backend::types::{CommandEvent, CommandOutcome},
    agent_tools::presentation::label,
    embedded_terminal::{self, ExitStatus, ScreenOptions, TerminalColors, TerminalSession},
    unicode_utils::{fit_display_width, truncate_display_width},
};
use std::ops::Range;

/// Shorter commands stay in Activity, so listing files does not move the view.
const REVEAL_AFTER: Duration = Duration::from_millis(300);
/// How long a result stays before an edited file returns at the end of a turn.
const DWELL: Duration = Duration::from_millis(2500);
/// Output is painted at most this often.
const OUTPUT_FRAME: Duration = Duration::from_millis(33);
pub(super) const STEP: Duration = Duration::from_millis(55);
/// Steps in every effect, as in the edit preview.
pub(super) const STEPS: u8 = 10;
const BREATH: Duration = Duration::from_millis(900);
const TYPING: Duration = Duration::from_millis(400);
/// Output kept for a command nobody has looked at yet.
const PENDING_LIMIT: usize = 1024 * 1024;
const COMMANDS_KEPT: usize = 8;
const FAILURES_KEPT: usize = 64;
/// The title and the command line above the output.
const HEADER_ROWS: usize = 2;
/// The marker and a space left of the output.
const MARGIN: usize = 2;

const GREEN: (u8, u8, u8) = (54, 192, 127);
const RED: (u8, u8, u8) = (212, 82, 80);

/// Where a new terminal shows up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    /// In the active window.
    Here,
    /// In a split below the active window.
    Below,
    /// In a split with the agent's other terminals, or below the file.
    Split,
    /// The same, but the focus stays where it is.
    Behind,
}

/// Identifies a command by conversation and provider id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CommandKey {
    pub(super) session: String,
    pub(super) id: String,
}

#[derive(Default)]
pub(super) struct Watch {
    /// Oldest first.
    commands: Vec<Command>,
    /// The command Follow shows in place of an edited file.
    shown: Option<CommandKey>,
    /// The user asked for it, so it stays until the agent does something else.
    requested: bool,
    /// Failures in a row, by conversation, directory and command line.
    failures: HashMap<(String, String, String), u32>,
    /// Row of the marker when it was last painted, so it can glide from there.
    marker: Option<usize>,
    /// Running command mentioned in the title of an edited file.
    chip: Option<CommandKey>,
    painted_chip: Option<String>,
}

struct Command {
    key: CommandKey,
    line: String,
    cwd: String,
    /// It runs in a terminal of Red's, so it can outlast the turn.
    owned: bool,
    /// It waits for an answer only the user can give.
    asking: bool,
    /// When a turn ended and left it running.
    left: Option<Instant>,
    /// The screen changed since it was painted.
    dirty: bool,
    started: Instant,
    /// When it took over the preview.
    revealed: Option<Instant>,
    /// An edit or a newer command came first, so it must not take over.
    passed_over: bool,
    marker_from: Option<usize>,
    pending: String,
    received: usize,
    last_output: Option<Instant>,
    end: Option<End>,
    screen: Option<TerminalSession>,
    /// The screen could not be created. Do not retry on every frame.
    broken: bool,
    size: (usize, usize),
    colors: TerminalColors,
    ink: Vec<(Range<usize>, Instant)>,
    /// Rows of error lines, once the command failed and its output was drawn.
    errors: Option<Vec<usize>>,
    error: usize,
    painted: Option<(Look, Instant)>,
}

#[derive(Clone, Copy)]
struct End {
    /// `None` when the turn ended first and Red stopped hearing about it.
    outcome: Option<CommandOutcome>,
    at: Instant,
    elapsed: Duration,
    /// Failures of the same command right before this run.
    failures: u32,
}

/// Everything animated in a frame. Nothing is painted while it stays the same.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Look {
    mark: &'static str,
    status: String,
    /// Characters of the command typed so far.
    typed: usize,
    marker: usize,
    trail: Option<usize>,
    /// Steps left for the freshest output.
    ink: u8,
    /// Step of the effect for a failure that turned into a pass.
    party: Option<u8>,
}

fn step(since: Duration) -> u8 {
    (since.as_millis() / STEP.as_millis()).min(u128::from(STEPS)) as u8
}

pub(super) fn seconds(elapsed: Duration, finished: bool) -> String {
    let total = elapsed.as_secs();
    match total {
        0..=9 if finished => format!("{:.1}s", elapsed.as_secs_f32()),
        0..=59 => format!("{total}s"),
        _ => format!("{}m {:02}s", total / 60, total % 60),
    }
}

/// Lines worth pointing at in the output of a failed command.
fn is_error_line(line: &str) -> bool {
    let line = line.trim_start().to_lowercase();
    [
        "error:",
        "error[",
        "fatal:",
        "panic:",
        "traceback (most recent",
        "--- fail",
        "fail:",
        "fail ",
        "failed ",
        "failed:",
        "assertionerror",
        "npm err",
        "✗",
        "✘",
        "✕",
        "×",
    ]
    .iter()
    .any(|start| line.starts_with(start))
        || [" panicked at ", ": error:", ": error ", ": fatal error"]
            .iter()
            .any(|part| line.contains(part))
        || line.trim_end().ends_with("... failed")
}

impl Command {
    fn is_running(&self) -> bool {
        self.end.is_none()
    }

    fn outcome(&self) -> Option<CommandOutcome> {
        self.end.and_then(|end| end.outcome)
    }

    fn has_failed(&self) -> bool {
        matches!(self.outcome(), Some(CommandOutcome::Failed(_)))
    }

    fn receive(&mut self, text: &str, now: Instant) {
        self.pending.push_str(text);
        self.received += text.len();
        self.last_output = Some(now);
        if self.pending.len() > PENDING_LIMIT {
            let mut cut = self.pending.len() - PENDING_LIMIT / 2;
            while !self.pending.is_char_boundary(cut) {
                cut += 1;
            }
            // Resume at a whole line, which is also unlikely to split an escape.
            cut += self.pending[cut..].find('\n').map_or(0, |at| at + 1);
            self.pending.drain(..cut);
        }
    }

    fn status(&self, now: Instant) -> String {
        let Some(end) = self.end else {
            let elapsed = seconds(now.saturating_duration_since(self.started), false);
            if self.asking {
                return format!("Needs you · {elapsed}");
            }
            let progress = self.screen.as_ref().and_then(TerminalSession::progress);
            return match progress {
                Some(percent) => format!("Running · {elapsed} · {percent}%"),
                None => format!("Running · {elapsed}"),
            };
        };
        let elapsed = seconds(end.elapsed, true);
        match end.outcome {
            Some(CommandOutcome::Passed) if end.failures > 0 => {
                format!("Passed on try {} · {elapsed}", end.failures + 1)
            }
            Some(CommandOutcome::Passed) => format!("Passed · {elapsed}"),
            Some(CommandOutcome::Failed(Some(code))) => {
                format!("Failed with exit code {code} · {elapsed}")
            }
            Some(CommandOutcome::Failed(None)) => format!("Failed · {elapsed}"),
            Some(CommandOutcome::Cancelled) => "Stopped".to_string(),
            None => "Turn ended · May still be running".to_string(),
        }
    }

    /// A pulse for output, a slow breath while quiet, then how it ended.
    fn mark(&self, now: Instant, still: bool) -> &'static str {
        if let Some(end) = self.end {
            let age = if still {
                STEPS
            } else {
                step(now.saturating_duration_since(end.at))
            };
            return match (end.outcome, age) {
                (Some(CommandOutcome::Passed), 0..=1 | 7..=8) => "✧",
                (Some(CommandOutcome::Passed), 2..=6) => "✦",
                (Some(CommandOutcome::Passed), _) => "✓",
                (Some(CommandOutcome::Failed(_)), _) => "✗",
                (Some(CommandOutcome::Cancelled), _) => "–",
                (None, _) => "◇",
            };
        }
        if still || self.asking {
            return "◆";
        }
        let quiet = self
            .last_output
            .map_or(Duration::MAX, |at| now.saturating_duration_since(at));
        if quiet < Duration::from_millis(150) {
            return "✦";
        }
        if quiet < Duration::from_millis(400) {
            return "✧";
        }
        let breath = now.saturating_duration_since(self.started).as_millis() / BREATH.as_millis();
        if breath.is_multiple_of(2) {
            "◆"
        } else {
            "◇"
        }
    }

    /// Where the marker rests: on the error it points at, or on the command.
    fn marker_target(&self) -> usize {
        let top = self
            .screen
            .as_ref()
            .map_or(0, |screen| screen.position().top);
        self.errors
            .as_ref()
            .and_then(|errors| errors.get(self.error)?.checked_sub(top))
            .filter(|row| *row < self.size.1)
            .map_or(1, |row| row + HEADER_ROWS)
    }

    /// Row of the marker on its way to `target`, and of the dot behind it.
    fn marker(&self, now: Instant, still: bool) -> (usize, Option<usize>) {
        let target = self.marker_target();
        // It leaves for the error when the command ends, and for the prompt before.
        let (from, since) = match (self.end, target) {
            (Some(end), row) if row != 1 => (1, Some(end.at)),
            _ => (self.marker_from.unwrap_or(target), self.revealed),
        };
        let age = since.map_or(STEPS, |at| step(now.saturating_duration_since(at)));
        if still || age >= 8 || from == target {
            return (target, None);
        }
        // Ease out: most of the way goes by at the start.
        let left = usize::from(8 - age);
        let distance = from.abs_diff(target) * left * left / 64;
        let (row, behind) = if from < target {
            (target - distance, (target - distance).checked_sub(1))
        } else {
            (target + distance, Some(target + distance + 1))
        };
        (row, behind.filter(|_| distance > 0))
    }

    fn look(&self, now: Instant, still: bool) -> Look {
        let length = self.line.chars().count();
        // It types itself while it is already running, never to delay it.
        let typed = match self.revealed {
            Some(at) if !still && self.is_running() => {
                let spent = now.saturating_duration_since(at);
                length * spent.min(TYPING).as_millis() as usize / TYPING.as_millis() as usize
            }
            _ => length,
        };
        let (marker, trail) = self.marker(now, still);
        let ink = self.ink.iter().map(|(_, at)| fresh(now, *at)).max();
        let party = self.end.filter(|end| {
            !still && end.failures > 0 && end.outcome == Some(CommandOutcome::Passed)
        });
        Look {
            mark: self.mark(now, still),
            status: self.status(now),
            typed,
            marker,
            trail,
            ink: ink.unwrap_or(0),
            party: party
                .map(|end| step(now.saturating_duration_since(end.at)))
                .filter(|step| *step < STEPS),
        }
    }

    /// Brings the screen up to date with its size, colors and output.
    fn prepare(&mut self, options: ScreenOptions, now: Instant, still: bool) {
        if self.broken {
            return;
        }
        let size = (usize::from(options.cols), usize::from(options.rows));
        if self.screen.is_none() {
            match TerminalSession::screen(&options) {
                Ok(screen) => self.screen = Some(screen),
                Err(error) => {
                    log!("could not show the agent's command: {error}");
                    self.broken = true;
                    return;
                }
            }
            self.size = size;
            self.colors = options.colors.clone();
        }
        let Some(screen) = &mut self.screen else {
            return;
        };
        if self.colors != options.colors {
            screen.set_colors(&options.colors);
            self.colors = options.colors;
        }
        if self.size != size {
            screen.resize(options.cols, options.rows);
            self.size = size;
            // Wrapping moved every row.
            self.ink.clear();
            self.errors = None;
        }
        self.ink.retain(|(_, at)| fresh(now, *at) > 0);
        self.dirty = false;
        if !self.pending.is_empty() {
            let before = screen.position().cursor.0;
            screen.feed(&std::mem::take(&mut self.pending));
            self.wet_ink(before, now, still);
        }
        // Releases a synchronized frame that never ended.
        if let Some(screen) = self.screen.as_mut().filter(|_| !self.owned) {
            screen.pump();
        }
        if self.errors.is_none() && self.has_failed() {
            let screen = self.screen.as_ref();
            let errors = screen.map(|screen| screen.rows_where(is_error_line));
            self.errors = Some(errors.and_then(Result::ok).unwrap_or_default());
            self.error = 0;
            self.show_error();
        }
    }

    /// Marks the rows written since the cursor was on row `before`.
    fn wet_ink(&mut self, before: usize, now: Instant, still: bool) {
        let Some(screen) = &self.screen else {
            return;
        };
        let (row, column) = screen.position().cursor;
        let new = before..row + usize::from(column > 0);
        let recent: usize = self.ink.iter().map(|(rows, _)| rows.len()).sum();
        if still || recent + new.len() > self.size.1 {
            // A flood has no fresh lines, only motion.
            self.ink.clear();
        } else if !new.is_empty() {
            self.ink.push((new, now));
        }
    }

    /// Scrolls to the current error unless it is already on screen.
    fn show_error(&mut self) {
        let row = self
            .errors
            .as_ref()
            .and_then(|errors| errors.get(self.error));
        if let (Some(row), Some(screen)) = (row, &mut self.screen) {
            let top = screen.position().top;
            if !(top..top + self.size.1).contains(row) {
                screen.scroll_to_row(row.saturating_sub(self.size.1 / 3));
            }
        }
    }

    fn next_error(&mut self, forward: bool) {
        let count = self.errors.as_ref().map_or(0, Vec::len);
        if count > 0 {
            let by = if forward { 1 } else { count - 1 };
            self.error = (self.error + by) % count;
            self.show_error();
        }
    }
}

/// Steps left before output that arrived at `at` stops standing out.
fn fresh(now: Instant, at: Instant) -> u8 {
    STEPS - step(now.saturating_duration_since(at))
}

impl Watch {
    /// Returns the preview to files. Commands stay available, but none that already
    /// started will take the preview over again.
    pub fn step_aside(&mut self) {
        self.shown = None;
        self.requested = false;
        self.chip = None;
        for command in &mut self.commands {
            command.passed_over = true;
        }
    }

    /// An edit takes over. A command that still runs shrinks into its title.
    pub fn yield_to_edit(&mut self) {
        self.step_aside();
        self.chip = self
            .commands
            .iter()
            .rfind(|command| command.is_running())
            .map(|command| command.key.clone());
    }

    pub fn is_showing(&self) -> bool {
        self.shown.is_some()
    }

    pub fn set_marker(&mut self, row: usize) {
        self.marker = Some(row);
    }

    fn find(&self, key: &CommandKey) -> Option<&Command> {
        self.commands.iter().find(|command| command.key == *key)
    }

    fn find_mut(&mut self, key: &CommandKey) -> Option<&mut Command> {
        self.commands.iter_mut().find(|command| command.key == *key)
    }

    fn current(&self) -> Option<&Command> {
        self.find(self.shown.as_ref()?)
    }

    fn current_mut(&mut self) -> Option<&mut Command> {
        let key = self.shown.clone()?;
        self.find_mut(&key)
    }

    fn start(&mut self, key: CommandKey, command: &str, cwd: String, now: Instant) {
        if self.find(&key).is_some() {
            return;
        }
        if self.commands.len() >= COMMANDS_KEPT {
            let shown = self.shown.clone();
            // One in Red's own terminal keeps it for the next. Their number has a limit.
            let disposable = |command: &Command| {
                !command.owned && !command.is_running() && Some(&command.key) != shown.as_ref()
            };
            let at = self
                .commands
                .iter()
                .position(disposable)
                .or_else(|| self.commands.iter().position(|command| !command.owned));
            if let Some(at) = at {
                self.commands.remove(at);
            }
        }
        self.commands.push(Command {
            key,
            line: label(command, 1024),
            cwd,
            owned: false,
            asking: false,
            left: None,
            dirty: false,
            started: now,
            revealed: None,
            passed_over: false,
            marker_from: None,
            pending: String::new(),
            received: 0,
            last_output: None,
            end: None,
            screen: None,
            broken: false,
            size: (0, 0),
            colors: TerminalColors::default(),
            ink: Vec::new(),
            errors: None,
            error: 0,
            painted: None,
        });
    }

    /// Starts a command in a terminal of Red's own, in place of the last one there.
    /// Without a screen, a window shows it already.
    pub fn start_owned(
        &mut self,
        key: CommandKey,
        command: &str,
        cwd: String,
        screen: Option<(TerminalSession, TerminalColors)>,
        now: Instant,
    ) {
        let was_shown = self.shown.as_ref() == Some(&key);
        self.commands.retain(|command| command.key != key);
        self.start(key.clone(), command, cwd, now);
        let Some(command) = self.find_mut(&key) else {
            return;
        };
        command.owned = true;
        command.passed_over = screen.is_none();
        if let Some((screen, colors)) = screen {
            let (cols, rows) = screen.size();
            command.size = (cols.into(), rows.into());
            command.screen = Some(screen);
            command.colors = colors;
            // The preview is on this terminal already, so it shows the next one at once.
            command.revealed = was_shown.then_some(now);
        } else if was_shown {
            self.shown = None;
        }
    }

    /// The screen of a terminal between two commands.
    pub fn take_owned(&mut self, key: &CommandKey) -> Option<TerminalSession> {
        self.find_mut(key)
            .filter(|command| command.owned)?
            .screen
            .take()
    }

    pub fn has_screen(&self, key: &CommandKey) -> bool {
        self.find(key)
            .is_some_and(|command| command.owned && command.screen.is_some())
    }

    /// How a command is doing, in one still character.
    pub fn sign(&self, key: &CommandKey) -> &'static str {
        match self.find(key) {
            Some(command) if command.asking => "?",
            Some(command) if command.is_running() => "●",
            Some(command) => match command.outcome() {
                Some(CommandOutcome::Passed) => "✓",
                Some(CommandOutcome::Failed(_)) => "✗",
                _ => "–",
            },
            None => "–",
        }
    }

    /// Gives a terminal another name.
    pub fn rename(&mut self, from: &CommandKey, to: &CommandKey) {
        if let Some(command) = self.find_mut(from) {
            command.key = to.clone();
        }
        for key in [&mut self.shown, &mut self.chip].into_iter().flatten() {
            if key == from {
                *key = to.clone();
            }
        }
    }

    /// Red has no more use for this terminal. What it shows can stay until then.
    pub fn release(&mut self, key: &CommandKey) {
        if let Some(command) = self.find_mut(key) {
            command.owned = false;
        }
    }

    pub fn owned_session(&mut self, key: &CommandKey) -> Option<&mut TerminalSession> {
        self.find_mut(key)
            .filter(|command| command.owned)?
            .screen
            .as_mut()
    }

    /// Reads what a command printed. Returns its exit and the time of its last output,
    /// or `None` if its terminal is gone.
    pub fn pump_owned(
        &mut self,
        key: &CommandKey,
        now: Instant,
        still: bool,
    ) -> Option<(Option<ExitStatus>, Option<Instant>)> {
        let command = self.find_mut(key).filter(|command| command.owned)?;
        let screen = command.screen.as_mut()?;
        let before = screen.position().cursor.0;
        let pumped = screen.pump();
        if pumped.changed {
            command.dirty = true;
            command.last_output = Some(now);
            command.wet_ink(before, now, still);
        }
        Some((pumped.exited, command.last_output))
    }

    /// Running commands of Red's own that no window has taken over.
    pub fn busy_commands(&self) -> impl Iterator<Item = String> + '_ {
        self.commands
            .iter()
            .filter(|command| command.owned && command.is_running() && command.screen.is_some())
            .map(|command| label(&command.line, 48))
    }

    /// How a command is doing, for the title of its window.
    pub fn title(
        &self,
        key: &CommandKey,
        now: Instant,
        still: bool,
    ) -> Option<(&'static str, String)> {
        let command = self.find(key)?;
        Some((command.mark(now, still), command.status(now)))
    }

    /// Output that a window has already read.
    pub fn note_output(&mut self, key: &CommandKey, at: Instant) {
        if let Some(command) = self.find_mut(key) {
            command.last_output = Some(at);
        }
    }

    pub fn set_asking(&mut self, key: &CommandKey, asking: bool) {
        if let Some(command) = self.find_mut(key) {
            command.asking = asking;
        }
    }

    fn finish(
        &mut self,
        key: &CommandKey,
        output: Option<String>,
        outcome: CommandOutcome,
        elapsed: Option<Duration>,
        now: Instant,
    ) {
        let Some(command) = self.commands.iter_mut().find(|c| c.key == *key) else {
            return;
        };
        if command.end.is_some() {
            return;
        }
        // Providers limit how much they stream, but repeat the end of it here.
        if let Some(output) = output.filter(|output| output.len() > command.received) {
            command.pending.clear();
            command.screen = None;
            command.ink.clear();
            command.receive(&output, now);
        }
        let attempt = (
            key.session.clone(),
            command.cwd.clone(),
            command.line.clone(),
        );
        let failures = match outcome {
            CommandOutcome::Passed => self.failures.remove(&attempt).unwrap_or(0),
            CommandOutcome::Failed(_) => {
                if self.failures.len() >= FAILURES_KEPT && !self.failures.contains_key(&attempt) {
                    self.failures.clear();
                }
                *self.failures.entry(attempt).or_default() += 1;
                0
            }
            CommandOutcome::Cancelled => 0,
        };
        command.end = Some(End {
            outcome: Some(outcome),
            at: now,
            elapsed: elapsed.unwrap_or_else(|| now.saturating_duration_since(command.started)),
            failures,
        });
    }

    /// The provider stops reporting on commands once their turn is over. Without a
    /// session, all of them are, and nothing it ran for Red is left.
    fn end_turn(&mut self, session: Option<&str>, now: Instant) {
        for command in &mut self.commands {
            let ended = session.is_none_or(|session| command.key.session == session);
            if ended && command.owned && session.is_some() {
                command.left = Some(now);
            } else if ended && command.end.is_none() {
                command.end = Some(End {
                    outcome: command.owned.then_some(CommandOutcome::Cancelled),
                    at: now,
                    elapsed: now.saturating_duration_since(command.started),
                    failures: 0,
                });
            }
        }
    }

    /// Time spent on an approval is not running time.
    fn approved(&mut self, session: &str, now: Instant) {
        for command in &mut self.commands {
            if command.key.session == session && command.is_running() && command.received == 0 {
                command.started = now;
                command.revealed = command.revealed.map(|_| now);
            }
        }
    }

    fn reveal(&mut self, key: CommandKey, now: Instant) {
        let marker = self.marker;
        self.step_aside();
        if let Some(command) = self.find_mut(&key) {
            command.revealed = Some(now);
            command.marker_from = marker;
            command.painted = None;
            self.shown = Some(key);
        }
    }

    /// Lets a command take over once it has run long enough to be worth watching.
    fn reveal_due(&mut self, now: Instant) -> bool {
        let due = self.commands.iter().rfind(|command| {
            !command.passed_over
                && command.revealed.is_none()
                && match command.end {
                    None => now.saturating_duration_since(command.started) >= REVEAL_AFTER,
                    // However quick, a fix is worth seeing.
                    Some(end) => end.failures > 0,
                }
        });
        let Some(key) = due.map(|command| command.key.clone()) else {
            return false;
        };
        self.reveal(key, now);
        true
    }

    /// Whether a command that is done, or left running, should make way for the edited
    /// file. A failure stays.
    fn is_over(&self, now: Instant) -> bool {
        self.current().is_none_or(|command| {
            !self.requested
                && !command.has_failed()
                && command
                    .end
                    .map(|end| end.at)
                    .or(command.left)
                    .is_some_and(|at| now.saturating_duration_since(at) >= DWELL)
        })
    }

    fn wants_frame(&self, now: Instant, still: bool) -> bool {
        let Some(command) = self.current() else {
            return false;
        };
        let Some((look, at)) = &command.painted else {
            return true;
        };
        let output = (command.dirty || !command.pending.is_empty())
            && !command.broken
            && now.saturating_duration_since(*at) >= OUTPUT_FRAME;
        output || *look != command.look(now, still)
    }

    /// The command an edit took over from, for the title of the edited file.
    pub fn chip(&self, now: Instant) -> Option<String> {
        let command = self.find(self.chip.as_ref()?)?;
        let name = label(&command.line, 24);
        Some(match command.outcome() {
            Some(CommandOutcome::Passed) => format!(" · ✓ {name}"),
            Some(CommandOutcome::Failed(_)) => format!(" · ✗ {name}"),
            Some(CommandOutcome::Cancelled) => return None,
            None if command.end.is_some() => return None,
            None => {
                let elapsed = now.saturating_duration_since(command.started);
                format!(" · ◇ {name} {}", seconds(elapsed, false))
            }
        })
    }

    pub fn painted_chip(&mut self, chip: Option<String>) {
        self.painted_chip = chip;
    }
}

impl Editor {
    /// Applies progress of a command the agent runs. Red never controls it.
    pub(super) fn agent_command_event(&mut self, session: &str, event: CommandEvent) {
        self.agent_command_event_at(session, event, Instant::now());
    }

    pub(super) fn agent_command_event_at(
        &mut self,
        session: &str,
        event: CommandEvent,
        now: Instant,
    ) {
        if !embedded_terminal::AVAILABLE {
            return;
        }
        let key = |id: String| CommandKey {
            session: session.to_string(),
            id,
        };
        match event {
            CommandEvent::Started { id, command, cwd } => {
                self.agent_watch.start(key(id), &command, cwd, now);
            }
            CommandEvent::Output { id, text } => {
                let key = key(id);
                if let Some(terminal) = self.terminals.agent_pane(&key) {
                    terminal.feed(&text);
                } else if let Some(command) = self.agent_watch.find_mut(&key) {
                    command.receive(&text, now);
                }
            }
            CommandEvent::Finished {
                id,
                output,
                outcome,
                elapsed,
            } => {
                let key = key(id);
                self.agent_watch.finish(&key, output, outcome, elapsed, now);
                self.end_agent_terminals(|other| *other == key);
            }
        }
    }

    pub(super) fn end_agent_commands(&mut self, session: &str) {
        self.agent_watch.end_turn(Some(session), Instant::now());
        self.end_agent_terminals(|key| key.session == session);
        self.announce_agent_runs(session);
    }

    /// The agent is gone. Windows opened from its commands keep what they have.
    pub(super) fn forget_agent_commands(&mut self) {
        self.forget_agent_runs();
        self.agent_watch.end_turn(None, Instant::now());
        self.end_agent_terminals(|_| true);
        self.agent_watch = Watch::default();
    }

    pub(super) fn agent_command_approved(&mut self, session: &str) {
        self.agent_watch.approved(session, Instant::now());
    }

    /// Tells windows opened from a command how it ended.
    fn end_agent_terminals(&mut self, matches: impl Fn(&CommandKey) -> bool) {
        let now = Instant::now();
        for command in &mut self.agent_watch.commands {
            if !matches(&command.key) || command.end.is_none() {
                continue;
            }
            // The full output replaces what was streamed only if the stream was cut.
            let output = std::mem::take(&mut command.pending);
            let line = label(&command.line, 48);
            let message = format!("{line} · {}", command.status(now));
            if let Some(terminal) = self.terminals.agent_pane(&command.key) {
                if !output.is_empty() {
                    // Clear the screen and history the streamed part left.
                    terminal.feed("\u{1b}[H\u{1b}[2J\u{1b}[3J");
                    terminal.feed(&output);
                }
                terminal.end(exit_status(command.outcome()), message);
            } else {
                command.pending = output;
            }
        }
    }

    pub(super) fn clear_agent_preview(&mut self) {
        self.agent_follow.clear();
        self.agent_watch.step_aside();
    }

    /// Advances the command preview. Returns whether it needs a new frame.
    pub(super) fn poll_agent_watch(&mut self) -> bool {
        self.poll_agent_watch_at(Instant::now())
    }

    /// Shows a command once it is worth watching. One in a terminal of the agent's own
    /// gets a split, without moving the focus. Returns whether the layout changed.
    pub(super) fn reveal_agent_command(&mut self) -> bool {
        self.reveal_agent_command_at(Instant::now())
    }

    pub(super) fn reveal_agent_command_at(&mut self, now: Instant) -> bool {
        if self.agent_watch.commands.is_empty() {
            return false;
        }
        // A command that waits for an approval is not running yet.
        let held = self.current_dialog.is_some() || self.agent_edit_decisions.is_waiting();
        if !self.config.agent.follow_tool_calls || held {
            return false;
        }
        let mut opened = false;
        // Several can start at once, and each gets its own.
        while self.is_following_agent() && self.terminal_split().is_some() {
            let placed = |key: &CommandKey| self.agent_terminals.was_placed(key);
            let next = self.agent_watch.commands.iter_mut().find(|command| {
                command.owned
                    && command.screen.is_some()
                    && command.is_running()
                    && now.saturating_duration_since(command.started) >= REVEAL_AFTER
                    && !placed(&command.key)
            });
            let Some(command) = next else {
                break;
            };
            command.passed_over = true;
            let key = command.key.clone();
            if self.agent_watch.shown.as_ref() == Some(&key) {
                self.agent_watch.shown = None;
            }
            self.open_command(key.clone(), Place::Behind);
            if !self.terminals.has_agent_pane(&key) {
                break;
            }
            opened = true;
        }
        self.agent_watch.reveal_due(now);
        opened
    }

    fn poll_agent_watch_at(&mut self, now: Instant) -> bool {
        if self.agent_watch.commands.is_empty() {
            return false;
        }
        if self.reveal_agent_command_at(now) {
            return true;
        }
        if self.agent_watch.is_showing()
            && !self.agent_manager.has_active_sessions()
            && self.agent_watch.is_over(now)
            && self.agent_follow.has_file()
        {
            self.agent_watch.shown = None;
            self.agent_follow.return_to_source();
            return true;
        }
        if self.agent_watch_window().is_some() {
            return self
                .agent_watch
                .wants_frame(now, self.config.agent.reduced_motion);
        }
        self.agent_preview().is_some()
            && self.agent_watch.chip(now) != self.agent_watch.painted_chip
    }

    /// Columns and rows of output the preview has room for.
    pub(super) fn agent_watch_size(&self) -> Option<(usize, usize)> {
        let window = self.agent_preview_window()?;
        Some((
            window.inner_width() - MARGIN,
            window.inner_height() - HEADER_ROWS,
        ))
    }

    /// The window that shows a command right now.
    pub(super) fn agent_watch_window(&self) -> Option<crate::window::Window> {
        self.agent_watch.current()?;
        self.agent_preview_window()
    }

    /// Paints the command over the active window. Returns whether there is one.
    pub(super) fn paint_agent_watch(&mut self, buffer: &mut RenderBuffer) -> bool {
        self.paint_agent_watch_at(buffer, Instant::now())
    }

    fn paint_agent_watch_at(&mut self, buffer: &mut RenderBuffer, now: Instant) -> bool {
        let Some(window) = self.agent_watch_window() else {
            return false;
        };
        let still = self.config.agent.reduced_motion;
        let (left, top) = (window.position.x, window.position.y);
        let (width, height) = (window.inner_width(), window.inner_height());
        let (cols, rows) = (width - MARGIN, height - HEADER_ROWS);
        let clamp = |size: usize| u16::try_from(size).unwrap_or(u16::MAX);
        let options = ScreenOptions {
            cols: clamp(cols),
            rows: clamp(rows),
            scrollback_lines: self.config.terminal.scrollback_lines,
            colors: self.terminal_colors(),
        };
        let base = self.theme.style.clone();
        let mut accent = self.theme.ui_style.popup_title.clone();
        accent.bold = true;
        let quiet = self.theme.gutter_style.clone();
        let theme = &self.theme;
        let Some(command) = self.agent_watch.current_mut() else {
            return false;
        };
        command.prepare(options, now, still);
        let look = command.look(now, still);

        buffer.fill_rect(left, top, width, height, ' ', &base, theme);
        let tint = |buffer: &mut RenderBuffer, row: usize, (r, g, b): (u8, u8, u8), a: u8| {
            for column in left..left + width {
                buffer.set_bg(column, top + row, &Color::Rgba { r, g, b, a }, theme);
            }
        };

        // Title: how it is going, and what can be done about it.
        let mut title = if command.owned {
            format!(" {} {} · {}", look.mark, command.key.id, look.status)
        } else {
            format!(" {} Agent terminal · {}", look.mark, look.status)
        };
        let open = if command.asking {
            "  Alt-t answer"
        } else {
            "  Alt-t open"
        };
        let mut hints = vec![open, "  Alt-q ask"];
        if command.errors.as_ref().is_some_and(|rows| rows.len() > 1) {
            hints.push("  Alt-j/k errors");
        }
        for hint in hints {
            if display_width(&title) + hint.len() <= width {
                title.push_str(hint);
            }
        }
        let title_width = display_width(&title);
        buffer.set_text(left, top, &fit_display_width(&title, width), &accent);
        if command.has_failed() {
            tint(buffer, 0, RED, 44);
        }
        if let Some(party) = look.party {
            // Sparks drift apart over the free end of the title.
            for spark in 0..6 {
                let column = title_width + 2 + spark * 5 + usize::from(party) * (spark + 1) / 4;
                let glyph = ["·", "✧", "✦", "✧", "·"][(usize::from(party) + spark) % 5];
                if column < width {
                    buffer.set_text(left + column, top, glyph, &accent);
                }
            }
            tint(buffer, 0, GREEN, (STEPS - party) * 9);
        }

        let typed: String = command.line.chars().take(look.typed).collect();
        let typing = look.typed < command.line.chars().count();
        let room = cols.saturating_sub(2 + usize::from(typing));
        buffer.set_text(left + MARGIN, top + 1, "$", &quiet);
        let mut prompt = truncate_display_width(&typed, room);
        if typing {
            prompt.push('▌');
        }
        let bold = Style {
            bold: true,
            ..base.clone()
        };
        buffer.set_text(left + MARGIN + 2, top + 1, &prompt, &bold);
        if let Some(party) = look.party {
            tint(buffer, 1, GREEN, (STEPS - party) * 5);
        }

        let mut first = 0;
        if let Some(screen) = &mut command.screen {
            screen.draw(|x, y, text, style| {
                if x < cols && y < rows {
                    let style = Style {
                        fg: style.fg.or(base.fg),
                        bg: style.bg.or(base.bg),
                        ..style.clone()
                    };
                    buffer.set_text(left + MARGIN + x, top + HEADER_ROWS + y, text, &style);
                }
            });
            first = screen.position().top;
        }
        let on_screen = |row: usize| row.checked_sub(first).filter(|row| *row < rows);
        for (fresh_rows, at) in &command.ink {
            let strength = fresh(now, *at) * 5;
            for row in fresh_rows.clone().filter_map(on_screen) {
                tint(buffer, HEADER_ROWS + row, GREEN, strength);
            }
        }
        for row in command
            .errors
            .iter()
            .flatten()
            .copied()
            .filter_map(on_screen)
        {
            tint(buffer, HEADER_ROWS + row, RED, 44);
        }
        if let Some(row) = look.trail.filter(|row| (1..height).contains(row)) {
            buffer.set_text(left, top + row, "·", &accent);
        }
        let marker = look.marker.min(height - 1);
        buffer.set_text(left, top + marker, "◆", &accent);

        command.painted = Some((look, now));
        self.agent_watch.set_marker(marker);
        true
    }

    /// Shortcuts of the command preview, pressed with Alt in the Agent pane.
    pub(super) fn handle_watch_key(&mut self, key: KeyCode) -> bool {
        if key == KeyCode::Char('t') {
            return self.agent_terminal_shortcut();
        }
        if self.agent_watch_window().is_none() {
            return false;
        }
        match key {
            KeyCode::Char('q') => {
                let Some(command) = self.agent_watch.current() else {
                    return false;
                };
                let line = label(&command.line, 200);
                let prompt = match command.outcome() {
                    Some(CommandOutcome::Failed(Some(code))) => {
                        format!("About `{line}` (exit code {code}): ")
                    }
                    _ => format!("About `{line}`: "),
                };
                self.load_agent_draft(&prompt);
            }
            KeyCode::Char('j' | 'k') => {
                if let Some(command) = self.agent_watch.current_mut() {
                    command.next_error(key == KeyCode::Char('j'));
                }
            }
            _ => return false,
        }
        true
    }

    /// Shows the latest command again, or opens the one on screen as a window.
    fn agent_terminal_shortcut(&mut self) -> bool {
        if !embedded_terminal::AVAILABLE {
            return false;
        }
        // A question comes first, and opens ready for the answer.
        if let Some(key) = self.agent_terminals.latest_asking().cloned() {
            self.answer_agent_terminal(&key);
            return true;
        }
        if self.agent_watch_window().is_none() {
            // Between turns, what the agent left running matters more than what is over.
            let left = self
                .agent_terminals
                .latest_running()
                .filter(|_| !self.agent_manager.has_active_sessions());
            let latest = self.agent_watch.commands.last().map(|command| &command.key);
            let Some(key) = left.or(latest).cloned() else {
                self.set_quiet_message(Some("The agent has not run a command yet".to_string()));
                return true;
            };
            // One in a terminal of its own opens right away.
            if self.agent_watch.has_screen(&key) || self.terminals.has_agent_pane(&key) {
                self.show_agent_terminal(&key);
                return true;
            }
            self.agent_watch.reveal(key, Instant::now());
            self.agent_watch.requested = true;
            // Without Follow there is no preview to show it in.
            if self.agent_watch_window().is_some() {
                return true;
            }
        }
        self.open_watched_command();
        true
    }

    /// Focuses the window of a command, and opens it if there is none.
    pub(super) fn show_agent_terminal(&mut self, key: &CommandKey) -> bool {
        if !self.focus_agent_terminal(key) {
            self.agent_watch.reveal(key.clone(), Instant::now());
            self.open_watched_command();
        }
        self.terminals.agent_pane(key).is_some()
    }

    fn open_watched_command(&mut self) {
        if let Some(key) = self.agent_watch.shown.take() {
            self.open_command(key, Place::Split);
        }
    }

    /// Opens a window on a command.
    pub(super) fn open_command(&mut self, key: CommandKey, place: Place) {
        let options = ScreenOptions {
            cols: 80,
            rows: 24,
            scrollback_lines: self.config.terminal.scrollback_lines,
            colors: self.terminal_colors(),
        };
        let now = Instant::now();
        let Some(at) = self.agent_watch.commands.iter().position(|c| c.key == key) else {
            return;
        };
        let command = &mut self.agent_watch.commands[at];
        if command.screen.is_none() {
            command.prepare(options, now, true);
        }
        if let Some(screen) = &mut command.screen {
            screen.feed(&std::mem::take(&mut command.pending));
        }
        let Some(session) = command.screen.take() else {
            self.set_legacy_message(Some("Could not open the agent's terminal".to_string()));
            return;
        };
        let line = label(&command.line, 48);
        let ending = command.end.map(|_| {
            let message = format!("{line} · {}", command.status(now));
            (exit_status(command.outcome()), message)
        });
        let colors = command.colors.clone();
        match self.open_agent_terminal(key.clone(), line, session, colors, place) {
            // The window owns the screen now, so the preview has nothing left to show.
            Ok(()) => {
                let owned = self.agent_watch.commands[at].owned;
                if let Some((status, message)) = ending {
                    if let Some(terminal) = self.terminals.agent_pane(&key) {
                        if owned {
                            terminal.settle(status);
                        } else {
                            terminal.end(status, message);
                        }
                    }
                    // The next command in a terminal of Red's own replaces it.
                    if !owned {
                        self.agent_watch.commands.remove(at);
                    }
                }
            }
            Err(session) => {
                self.agent_watch.commands[at].screen = Some(*session);
                if place != Place::Here {
                    self.agent_watch.shown = Some(key);
                }
            }
        }
    }

    /// Clicks and wheel events never reach the file under the preview.
    pub(super) fn handle_watch_mouse(&mut self, mouse: &MouseEvent) -> Option<KeyAction> {
        let window = self.agent_watch_window()?;
        if !window.contains_position(mouse.column.into(), mouse.row.into()) {
            return None;
        }
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let shown = self.agent_watch.shown.clone();
                match shown.filter(|key| self.agent_terminals.is_asking(key)) {
                    Some(key) => self.answer_agent_terminal(&key),
                    None => self.open_watched_command(),
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let lines = isize::try_from(self.config.mouse_scroll_lines.unwrap_or(3))
                    .unwrap_or(isize::MAX);
                let up = mouse.kind == MouseEventKind::ScrollUp;
                if let Some(screen) = self.agent_watch.current_mut()?.screen.as_mut() {
                    screen.wheel(if up { -lines } else { lines });
                }
            }
            _ => return None,
        }
        Some(KeyAction::Single(Action::Refresh))
    }
}

fn exit_status(outcome: Option<CommandOutcome>) -> ExitStatus {
    ExitStatus {
        code: match outcome {
            Some(CommandOutcome::Passed) => 0,
            Some(CommandOutcome::Failed(Some(code))) => u32::try_from(code).unwrap_or(1),
            _ => 1,
        },
    }
}

#[cfg(all(test, feature = "terminal"))]
#[path = "agent_watch_tests.rs"]
mod tests;
