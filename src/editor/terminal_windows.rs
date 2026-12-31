//! Terminal windows.
//!
//! A terminal is a generated read-only buffer plus a [`TerminalSession`]. While it is
//! *live*, its windows draw the emulator's screen and the focused one sends every key
//! except the prefix to the program. *Freezing* copies the output into the buffer, so
//! motions, search and yank work on it like on any other text. Focus alone decides
//! where keys go: there is no terminal mode to enter or leave.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use super::{
    agent_watch::{CommandKey, Place, Spot},
    render_buffer::RenderBuffer,
    shared_terminals::{Job, Share},
    terminal_control::{Control, Title},
    watch_effects::{is_error_line, Ink},
    Action, Editor, FocusTarget, GoToLinePosition, HighlightSpan, Mode,
};
use crate::{
    buffer::{Buffer, BufferId, SyntaxSelection},
    config::KeyAction,
    embedded_terminal::{
        ExitStatus, MouseInput, ScreenOptions, SpawnOptions, TerminalColors, TerminalCursor,
        TerminalCursorShape, TerminalSession, Transcript,
    },
    log,
    plugin::Runtime,
    theme::Style,
    window::{Direction, Window, WindowId, WindowManager},
};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind,
};

/// Output can arrive faster than it is worth painting.
const FRAME_INTERVAL: Duration = Duration::from_millis(15);
/// A shell that dies this quickly has something to say, so its window stays open.
const FAILED_START: Duration = Duration::from_secs(1);
const MAX_NAME_WIDTH: usize = 48;
const DEFAULT_PREFIX: &str = "Ctrl-w";

const ANSI_THEME_KEYS: [&str; 16] = [
    "terminal.ansiBlack",
    "terminal.ansiRed",
    "terminal.ansiGreen",
    "terminal.ansiYellow",
    "terminal.ansiBlue",
    "terminal.ansiMagenta",
    "terminal.ansiCyan",
    "terminal.ansiWhite",
    "terminal.ansiBrightBlack",
    "terminal.ansiBrightRed",
    "terminal.ansiBrightGreen",
    "terminal.ansiBrightYellow",
    "terminal.ansiBrightBlue",
    "terminal.ansiBrightMagenta",
    "terminal.ansiBrightCyan",
    "terminal.ansiBrightWhite",
];

/// The least a split leaves each terminal, with its title.
const MIN_COLUMNS: usize = 60;
const MIN_ROWS: usize = 7;
/// The least a file keeps when a terminal opens below it.
const MIN_FILE_ROWS: usize = 8;

#[derive(Default)]
pub(super) struct TerminalManager {
    /// Oldest first; the last one used is what the toggle returns to.
    panes: Vec<TerminalPane>,
    /// Where the toggle came from.
    pub(super) return_to: Option<FocusTarget>,
    /// The last terminal that lost its window to another one, and that one.
    covered: Option<(BufferId, BufferId)>,
    /// What the window of the newest terminal showed before, if it is not a new split.
    replaced: Option<BufferId>,
    last_frame: Option<Instant>,
    frame_owed: bool,
    /// Terminal that received a mouse press and is owed the rest of the gesture.
    mouse_owner: Option<BufferId>,
    /// A press that becomes a selection if the pointer moves.
    selection_start: Option<MouseEvent>,
}

pub(super) struct TerminalPane {
    buffer_id: BufferId,
    /// Set when the agent runs the command and this only shows its output.
    pub(super) agent: Option<CommandKey>,
    /// Red runs the agent's command, so the user can take control of it.
    pub(super) owned: bool,
    /// When control last changed hands.
    pub(super) handoff: Option<Instant>,
    /// The user came to answer a question, so returning control takes them back.
    pub(super) answering: bool,
    pub(super) painted_title: Option<Title>,
    /// What the agent calls a terminal of the user's, after an `@`.
    handle: String,
    /// The conversation the user shares it with.
    pub(super) share: Option<Share>,
    pub(super) job: Option<Job>,
    /// The agent ran the last command here, and what it left behind can still print.
    pub(super) agent_ran: bool,
    /// Says how the command ended, in place of its exit code.
    ending: Option<String>,
    pub(super) session: TerminalSession,
    /// `None` for an interactive shell.
    command: Option<String>,
    pub(super) label: String,
    started: Instant,
    cursor: Option<TerminalCursor>,
    colors: TerminalColors,
    frozen: Option<Frozen>,
    exit: Option<Exit>,
    last_output: Option<Instant>,
    pub(super) ink: Ink,
    /// Rows of error lines, once the agent's command failed.
    pub(super) errors: Option<Vec<usize>>,
}

struct Frozen {
    spans: Vec<(std::ops::Range<usize>, Style)>,
    /// Frozen output wraps where the terminal did. This restores each window's choice.
    previous_wrap: HashMap<WindowId, bool>,
}

#[derive(Clone, Copy)]
struct Exit {
    status: ExitStatus,
    /// Keep the output instead of closing the window.
    keep: bool,
    announced: bool,
}

impl TerminalPane {
    fn new(
        buffer_id: BufferId,
        session: TerminalSession,
        command: Option<String>,
        label: String,
        colors: TerminalColors,
    ) -> Self {
        Self {
            buffer_id,
            agent: None,
            owned: false,
            handoff: None,
            answering: false,
            painted_title: None,
            handle: String::new(),
            share: None,
            job: None,
            agent_ran: false,
            ending: None,
            session,
            command,
            label,
            started: Instant::now(),
            cursor: None,
            colors,
            frozen: None,
            exit: None,
            last_output: None,
            ink: Ink::default(),
            errors: None,
        }
    }

    pub(super) fn started(&self) -> Instant {
        self.started
    }

    /// The first row on screen with an error line.
    pub(super) fn error_in_sight(&self) -> Option<usize> {
        let errors = self.errors.as_ref().filter(|_| self.frozen.is_none())?;
        let top = self.session.position().top;
        let height = usize::from(self.session.size().1);
        let mut rows = errors.iter().filter_map(|row| row.checked_sub(top));
        rows.find(|row| *row < height)
    }

    pub(super) fn feed(&mut self, text: &str) {
        self.session.feed(text);
    }

    pub(super) fn session_mut(&mut self) -> &mut TerminalSession {
        &mut self.session
    }

    pub(super) fn user_has_control(&self) -> bool {
        !self.session.is_read_only()
    }

    pub(super) fn exit_status(&self) -> Option<ExitStatus> {
        self.exit.map(|exit| exit.status)
    }

    pub(super) fn last_output(&self) -> Option<Instant> {
        self.last_output
    }

    /// The program ended before this window opened.
    pub(super) fn settle(&mut self, status: ExitStatus) {
        self.exit = Some(Exit {
            status,
            keep: true,
            announced: true,
        });
    }

    /// Another program runs in this terminal now.
    pub(super) fn restart(&mut self, label: String) {
        self.command = Some(label.clone());
        self.label = label;
        self.started = Instant::now();
        self.exit = None;
        self.ending = None;
        self.last_output = None;
        self.answering = false;
        self.ink.clear();
        self.errors = None;
    }

    pub(super) fn buffer_id(&self) -> BufferId {
        self.buffer_id
    }

    pub(super) fn name(&self) -> String {
        format!("@{}", self.handle)
    }

    pub(super) fn is_shell(&self) -> bool {
        self.command.is_none()
    }

    pub(super) fn folder(&self) -> Option<std::path::PathBuf> {
        self.session.directory()
    }

    /// Makes this a terminal of the user's own.
    pub(super) fn disown(&mut self) {
        self.agent = None;
        self.owned = false;
        self.command = None;
        self.label = "shell".to_string();
    }

    /// Nothing runs in it, and nobody is using it.
    fn is_finished(&self) -> bool {
        let is_used =
            self.agent.is_some() && (self.is_frozen() || self.owned && self.user_has_control());
        self.exit.is_some_and(|exit| exit.keep) && !is_used
    }

    pub(super) fn is_frozen(&self) -> bool {
        self.frozen.is_some()
    }

    pub(super) fn end(&mut self, status: ExitStatus, message: String) {
        self.session.finish(status);
        self.ending = Some(message);
    }
}

/// The word that names the program of a command line. Names are shown, and agents see
/// them, so it must never be a part of anything else, such as `secret` in
/// `TOKEN=secret npm start`. `None` if that is not certain.
fn program_word(line: &str) -> Option<String> {
    // Only a shell can tell where a word ends that has one of these in it.
    let is_plain = |word: &str| !word.contains([';', '&', '|', '<', '>', '(', ')', '`', '$', '\\']);
    let is_name = |name: &str| {
        let name = name.trim_end_matches('+');
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    let first = line.split_whitespace().next()?;
    if !first.contains(['=', '\'', '"']) {
        return is_plain(first).then(|| first.to_string());
    }
    for word in shlex::split(line)? {
        if !is_plain(&word) {
            return None;
        }
        match word.split_once('=') {
            Some((name, _)) if is_name(name) => {}
            Some(_) => return None,
            None => return Some(word),
        }
    }
    None
}

impl TerminalManager {
    /// The window opened from a command the agent runs.
    pub(super) fn agent_pane(&mut self, key: &CommandKey) -> Option<&mut TerminalPane> {
        self.panes
            .iter_mut()
            .find(|pane| pane.agent.as_ref() == Some(key))
    }

    /// Terminals an agent may use or has a command in, ended ones included.
    pub(super) fn shared_terminals(&self) -> impl Iterator<Item = &TerminalPane> {
        let is_shared = |pane: &&TerminalPane| pane.share.is_some() || pane.job.is_some();
        self.panes.iter().filter(is_shared)
    }

    /// The user's own terminals, the one used last at the end.
    pub(super) fn own_terminals(&self) -> impl Iterator<Item = &TerminalPane> {
        let is_open = |pane: &&TerminalPane| pane.agent.is_none() && pane.exit.is_none();
        self.panes.iter().filter(is_open)
    }

    pub(super) fn own_terminal(&self, handle: &str) -> Option<BufferId> {
        let mut own = self.own_terminals();
        own.find(|pane| pane.handle.eq_ignore_ascii_case(handle))
            .map(|pane| pane.buffer_id)
    }

    pub(super) fn latest_own(&self) -> Option<BufferId> {
        self.own_terminals().last().map(|pane| pane.buffer_id)
    }

    /// The user may say `@fish` for the shell that Red calls `@shell`. Of several it is the
    /// one used last.
    pub(super) fn own_shell_called(&self, program: &str) -> Option<&TerminalPane> {
        let shell = default_shell();
        let shell = shell.rsplit('/').next().unwrap_or_default();
        if !program.eq_ignore_ascii_case(shell) || self.own_terminal(program).is_some() {
            return None;
        }
        self.own_terminals().filter(|pane| pane.is_shell()).last()
    }

    /// Names a terminal of the user's after what runs in it: `shell`, `shell-2`, `npm`.
    pub(super) fn give_handle(&mut self, id: BufferId) {
        let Some(pane) = self.pane(id) else {
            return;
        };
        let program = |line: &str| {
            let word = program_word(line)?;
            let word = word.rsplit('/').next()?;
            let is_plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
            let word: String = word.chars().filter(|c| is_plain(*c)).take(16).collect();
            (!word.is_empty()).then_some(word)
        };
        let base = match pane.command.as_deref() {
            Some(line) => program(line).unwrap_or_else(|| "terminal".to_string()),
            None => "shell".to_string(),
        };
        let handle = std::iter::once(base.clone())
            .chain((2..).map(|number| format!("{base}-{number}")))
            .find(|handle| {
                let same = |pane: &TerminalPane| pane.buffer_id != id && pane.handle == *handle;
                !self.panes.iter().any(same)
            });
        if let (Some(pane), Some(handle)) = (self.pane_mut(id), handle) {
            pane.handle = handle;
        }
    }

    pub(super) fn has_agent_pane(&self, key: &CommandKey) -> bool {
        self.panes
            .iter()
            .any(|pane| pane.agent.as_ref() == Some(key))
    }

    pub(super) fn pane(&self, id: BufferId) -> Option<&TerminalPane> {
        self.panes.iter().find(|pane| pane.buffer_id == id)
    }

    pub(super) fn pane_mut(&mut self, id: BufferId) -> Option<&mut TerminalPane> {
        self.panes.iter_mut().find(|pane| pane.buffer_id == id)
    }

    fn is_live(&self, id: BufferId) -> bool {
        self.pane(id).is_some_and(|pane| pane.frozen.is_none())
    }

    /// Takes the terminal out of a window nobody can see.
    pub(super) fn take_pane(&mut self, id: BufferId) -> Option<TerminalSession> {
        let at = self.panes.iter().position(|pane| pane.buffer_id == id)?;
        let taken = self.panes.drain(at..=at).next();
        taken.map(|pane| pane.session)
    }

    pub(super) fn clear(&mut self) {
        self.panes.clear();
    }

    /// Ends one terminal. Its buffer and windows are the caller's business.
    pub(super) fn end(&mut self, id: BufferId) {
        self.panes.retain(|pane| pane.buffer_id != id);
        self.covered.take_if(|(_, by)| *by == id);
    }
}

impl Editor {
    pub(super) fn window_terminal(&self, window: &Window) -> Option<BufferId> {
        self.buffer_manager
            .get(window.buffer_index)
            .filter(|buffer| buffer.terminal)
            .map(Buffer::id)
    }

    /// The live terminal in the active window, whoever has the keyboard.
    pub(super) fn active_live_terminal(&self) -> Option<BufferId> {
        self.window_terminal(self.window())
            .filter(|id| self.terminals.is_live(*id))
    }

    /// Whether keys reach the active window rather than a prompt, dialog or pane.
    fn active_window_has_keyboard(&self) -> bool {
        #[cfg(feature = "helix")]
        if self.felix_prompt().is_some() {
            return false;
        }
        self.keyboard_shortcuts.is_none()
            && !self.guide_has_keyboard()
            && self.substitute_confirmation.is_none()
            && self.pane_resize_mode.is_none()
            && !self.has_term()
            && !self.workspace_manager.is_active()
            && !self.panel_manager.has_focused_panel()
            && self
                .current_dialog
                .as_ref()
                .is_none_or(|dialog| dialog.allows_event_passthrough())
    }

    /// The live terminal that receives keys right now.
    pub(super) fn focused_terminal(&self) -> Option<BufferId> {
        self.active_live_terminal()
            .filter(|_| self.active_window_has_keyboard())
    }

    /// Routes keys and pastes. `None` leaves the event to the rest of the editor.
    pub(super) fn terminal_key_event(&mut self, event: &Event) -> Option<Option<KeyAction>> {
        if self.waiting_key_action.is_some() {
            // The key after the prefix. A paste cancels it and is typed.
            if !matches!(event, Event::Paste(_)) {
                return None;
            }
        }
        let pressed = matches!(event, Event::Key(key) if key.kind != KeyEventKind::Release);
        if pressed && self.pane_resize_mode.is_some() {
            // The user is resizing this window, not typing into it.
            return None;
        }
        let Some(id) = self.focused_terminal() else {
            return self.frozen_terminal_key(event);
        };
        match event {
            Event::Paste(text) => {
                self.waiting_key_action = None;
                self.waiting_command = None;
                self.clear_keymap_hints();
                let pane = self.terminals.pane_mut(id)?;
                if pane.session.is_read_only() {
                    self.explain_read_only();
                    return Some(Some(KeyAction::Single(Action::Refresh)));
                }
                // Otherwise the shell only puts it into its line.
                if text.contains(['\r', '\n']) && !pane.session.brackets_pastes() {
                    pane.note_enter();
                }
                pane.session.paste(text);
                Some(None)
            }
            Event::Key(key) => {
                if key.kind == KeyEventKind::Release {
                    return Some(None);
                }
                self.clear_keymap_hints();
                let name = Self::key_string_for_event(event);
                let (prefix, _) = self.terminal_prefix();
                if name.as_deref() == Some(prefix.as_str()) {
                    return Some(Some(KeyAction::Nested(self.terminal_prefix_keys(&prefix))));
                }
                if name
                    .as_ref()
                    .is_some_and(|name| self.toggles_terminal(name, key))
                {
                    return Some(Some(KeyAction::Single(Action::ToggleTerminal)));
                }
                if self.active_terminal_control() == Some(Control::Idle) {
                    if let Some(keys) = self.chapter_keys(event) {
                        return Some(Some(KeyAction::Nested(keys)));
                    }
                }
                if self.terminals.pane(id)?.session.is_read_only() {
                    return Some(self.read_only_key(key, &name.unwrap_or_default()));
                }
                let pane = self.terminals.pane_mut(id)?;
                let is_control = key.modifiers == KeyModifiers::CONTROL;
                if key.code == KeyCode::Enter
                    || is_control && matches!(key.code, KeyCode::Char('j' | 'm'))
                {
                    pane.note_enter();
                }
                pane.session.send_key(key);
                Some(None)
            }
            _ => None,
        }
    }

    /// Nothing can be typed into the agent's commands, so keys read the output instead.
    /// Where the user could take control, typing says how.
    fn read_only_key(&mut self, key: &KeyEvent, name: &str) -> Option<KeyAction> {
        let types = matches!(
            key.code,
            KeyCode::Char(_) | KeyCode::Backspace | KeyCode::Tab
        ) && !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER);
        if matches!(name, "i" | "a" | "I" | "A" | "Enter")
            || types && self.active_terminal_control() == Some(Control::Agent)
        {
            self.explain_read_only();
            return Some(KeyAction::Single(Action::Refresh));
        }
        let mut actions = vec![Action::FreezeTerminal];
        match self.normal_keys().get(name)? {
            KeyAction::Single(action) => actions.push(action.clone()),
            KeyAction::Multiple(more) => actions.extend(more.iter().cloned()),
            // The rest of a sequence works once the output is frozen.
            _ => {}
        }
        Some(KeyAction::Multiple(actions))
    }

    fn explain_read_only(&mut self) {
        let (prefix, _) = self.terminal_prefix();
        let message = match self.active_terminal_control() {
            Some(Control::Agent) if self.active_shared_terminal().is_some() => {
                format!("The agent has your shell · {prefix} Enter takes it back")
            }
            Some(Control::Idle) => {
                format!("Nothing runs here · {prefix} Enter opens your shell in it")
            }
            Some(_) => {
                format!(
                    "The agent has control · {prefix} Enter takes it · {prefix} [ copies output"
                )
            }
            None => "The agent runs this command · Move, search and yank its output".to_string(),
        };
        self.set_legacy_message(Some(message));
    }

    /// In frozen output, the keys that would start typing return to the program.
    fn frozen_terminal_key(&mut self, event: &Event) -> Option<Option<KeyAction>> {
        if self.has_control_key()
            && self.mode == Mode::Normal
            && self.active_window_has_keyboard()
            && !self.is_waiting_for_key_sequence()
        {
            // Control can change hands while the user reads frozen output.
            let (prefix, _) = self.terminal_prefix();
            // Where nothing is shared, the key keeps what it means in Normal mode.
            let is_free = self.active_terminal_control().is_some()
                || matches!(
                    self.normal_keys().get(&prefix),
                    None | Some(KeyAction::Nested(_))
                );
            if is_free && Self::key_string_for_event(event).as_deref() == Some(prefix.as_str()) {
                let mut keys = self.window_keys(&prefix);
                self.add_control_keys(&mut keys);
                return Some(Some(KeyAction::Nested(keys)));
            }
        }
        if let Some(keys) = self.chapter_keys(event) {
            return Some(Some(KeyAction::Nested(keys)));
        }
        let Event::Key(KeyEvent {
            code: KeyCode::Char('i' | 'a' | 'I' | 'A' | 'q') | KeyCode::Enter,
            modifiers: KeyModifiers::NONE | KeyModifiers::SHIFT,
            kind: KeyEventKind::Press,
            ..
        }) = event
        else {
            return None;
        };
        (self.current_buffer().terminal
            && self.mode == Mode::Normal
            && self.active_window_has_keyboard()
            && !self.is_waiting_for_key_sequence())
        .then_some(Some(KeyAction::Single(Action::ResumeTerminal)))
    }

    /// `[[` and `]]` move between the commands of an agent's terminal.
    fn chapter_keys(&self, event: &Event) -> Option<HashMap<String, KeyAction>> {
        let owned = self
            .terminals
            .pane(self.current_buffer().id())
            .is_some_and(|pane| pane.owned);
        if !owned
            || self.mode != Mode::Normal
            || !self.active_window_has_keyboard()
            || self.is_waiting_for_key_sequence()
        {
            return None;
        }
        let name = Self::key_string_for_event(event)?;
        let action = match name.as_str() {
            "[" => Action::TerminalChapter(/*forward*/ false),
            "]" => Action::TerminalChapter(/*forward*/ true),
            _ => return None,
        };
        let mut keys = match self.normal_keys().get(&name) {
            Some(KeyAction::Nested(keys)) => keys.clone(),
            _ => HashMap::new(),
        };
        let action = if self.active_live_terminal().is_some() {
            KeyAction::Multiple(vec![Action::FreezeTerminal, action])
        } else {
            KeyAction::Single(action)
        };
        keys.insert(name, action);
        Some(keys)
    }

    /// Moves to where the previous or next command in frozen output ended.
    pub(super) fn go_to_terminal_chapter(&mut self, forward: bool) {
        let line = self.window().vtop + self.window().cy;
        let text = self.current_buffer().contents();
        let mut ends = text
            .lines()
            .enumerate()
            .filter(|(_, line)| super::agent_terminals::is_chapter_end(line))
            .map(|(at, _)| at);
        let target = if forward {
            ends.find(|at| *at > line)
        } else {
            ends.take_while(|at| *at < line).last()
        };
        match target {
            Some(target) => self.position_at_line(target + 1, GoToLinePosition::Center),
            None => self.set_legacy_message(Some("No more commands here".to_string())),
        }
    }

    /// Normal-mode keys of the editing model in use.
    fn normal_keys(&self) -> &HashMap<String, KeyAction> {
        #[cfg(feature = "helix")]
        if self.config.editing_model == crate::config::EditingModel::Helix {
            return &super::felix::native_keys().normal;
        }
        &self.config.keys.normal
    }

    /// A key bound directly to the toggle works from inside a terminal too, as long
    /// as it is not a character the program needs.
    fn toggles_terminal(&self, name: &str, key: &KeyEvent) -> bool {
        let typed = matches!(key.code, KeyCode::Char(_))
            && !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER);
        !typed
            && matches!(
                self.normal_keys().get(name),
                Some(KeyAction::Single(Action::ToggleTerminal))
            )
    }

    /// The configured prefix, or the default when it would lock the user in.
    pub(super) fn terminal_prefix(&self) -> (String, KeyEvent) {
        parse_prefix(&self.config.terminal.prefix).unwrap_or_else(|| {
            (
                DEFAULT_PREFIX.to_string(),
                KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL),
            )
        })
    }

    /// Window commands plus the few keys that only make sense in a terminal.
    fn terminal_prefix_keys(&self, prefix: &str) -> HashMap<String, KeyAction> {
        let mut keys = self.window_keys(prefix);
        self.add_control_keys(&mut keys);
        for (key, action) in [
            (prefix, Action::SendTerminalPrefix),
            (".", Action::SendTerminalPrefix),
            ("[", Action::FreezeTerminal),
            (":", Action::EnterMode(Mode::Command)),
        ] {
            keys.insert(key.to_string(), KeyAction::Single(action));
        }
        keys
    }

    fn window_keys(&self, prefix: &str) -> HashMap<String, KeyAction> {
        let normal = self.normal_keys();
        [prefix, DEFAULT_PREFIX]
            .into_iter()
            .find_map(|key| match normal.get(key) {
                Some(KeyAction::Nested(keys)) => Some(keys.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    /// A terminal of the user's own has it even if nothing is shared: a message that waits
    /// may name it.
    fn has_control_key(&self) -> bool {
        let id = self.window_terminal(self.window());
        let pane = id.and_then(|id| self.terminals.pane(id));
        let is_own = pane.is_some_and(|pane| pane.agent.is_none());
        is_own && !self.config.disable_ai || self.active_terminal_control().is_some()
    }

    /// Keys for terminals, and for one that can change hands. Where nothing is shared, the
    /// user's own bindings come first.
    fn add_control_keys(&self, keys: &mut HashMap<String, KeyAction>) {
        let is_shared = self.active_terminal_control().is_some();
        let mut add = |key: &str, action| {
            if is_shared || !keys.contains_key(key) {
                keys.insert(key.to_string(), KeyAction::Single(action));
            }
        };
        if self.window_terminal(self.window()).is_some() {
            add("Tab", Action::NextTerminal);
        }
        if self.has_control_key() {
            add("Enter", Action::ToggleTerminalControl);
        }
    }

    /// Routes the pointer. `None` leaves the event to the rest of the editor.
    pub(super) fn terminal_mouse_event(&mut self, mouse: &MouseEvent) -> Option<Option<KeyAction>> {
        let released = matches!(mouse.kind, MouseEventKind::Up(_));
        let moving = matches!(mouse.kind, MouseEventKind::Drag(_)) || released;
        // A gesture belongs to the terminal it started in, even outside its window.
        if moving {
            if let Some(owner) = self.terminals.mouse_owner {
                if released {
                    self.terminals.mouse_owner = None;
                }
                if let Some((window, _)) = self.terminal_window(owner) {
                    self.forward_mouse(owner, &window, mouse);
                }
                return Some(None);
            }
            if let Some(start) = self.terminals.selection_start.take() {
                if released {
                    return Some(None);
                }
                return Some(Some(KeyAction::Multiple(vec![
                    Action::FreezeTerminal,
                    Action::MousePress {
                        column: start.column,
                        row: start.row,
                        modifiers: KeyModifiers::NONE,
                    },
                    Action::MouseDrag {
                        column: mouse.column,
                        row: mouse.row,
                        finish: false,
                    },
                ])));
            }
            return None;
        }

        let (x, y) = (usize::from(mouse.column), usize::from(mouse.row));
        let window = self.window_manager.window_at_position(x, y)?.1.clone();
        if let Some(handled) = self.agent_title_mouse(&window, mouse) {
            return Some(handled);
        }
        let id = self
            .window_terminal(&window)
            .filter(|id| self.terminals.is_live(*id))?;
        let (left, top, width, height) = self.terminal_area(&window);
        if !(left..left + width).contains(&x) || !(top..top + height).contains(&y) {
            return None;
        }
        // Shift reaches past a program that captures the mouse, as in other terminals.
        let bypass = mouse.modifiers.contains(KeyModifiers::SHIFT);
        match mouse.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                if bypass || !self.forward_mouse(id, &window, mouse) {
                    let lines = isize::try_from(self.config.mouse_scroll_lines.unwrap_or(3))
                        .unwrap_or(isize::MAX);
                    let up = mouse.kind == MouseEventKind::ScrollUp;
                    let session = &mut self.terminals.pane_mut(id)?.session;
                    session.wheel(if up { -lines } else { lines });
                }
                Some(None)
            }
            MouseEventKind::Down(button) => {
                // The click that focuses a terminal is not also a click in its program.
                let refocused = self.focus_target(&FocusTarget::Window(window.id));
                if !refocused && !bypass && self.forward_mouse(id, &window, mouse) {
                    self.terminals.mouse_owner = Some(id);
                } else if button == crossterm::event::MouseButton::Left {
                    self.terminals.selection_start = Some(*mouse);
                }
                Some(refocused.then_some(KeyAction::Single(Action::Refresh)))
            }
            MouseEventKind::Moved => {
                self.forward_mouse(id, &window, mouse);
                Some(None)
            }
            _ => None,
        }
    }

    /// Returns false if the program did not ask for the mouse.
    fn forward_mouse(&mut self, id: BufferId, window: &Window, mouse: &MouseEvent) -> bool {
        let (left, top, width, height) = self.terminal_area(window);
        let input = match mouse.kind {
            MouseEventKind::Down(button) => MouseInput::Press(button),
            MouseEventKind::Up(button) => MouseInput::Release(button),
            MouseEventKind::Drag(button) => MouseInput::Drag(button),
            MouseEventKind::Moved => MouseInput::Move,
            MouseEventKind::ScrollUp => MouseInput::WheelUp,
            MouseEventKind::ScrollDown => MouseInput::WheelDown,
            _ => return false,
        };
        let within = |at: u16, start: usize, length: usize| {
            usize::from(at)
                .saturating_sub(start)
                .min(length.saturating_sub(1))
        };
        let x = within(mouse.column, left, width);
        let y = within(mouse.row, top, height);
        self.terminals
            .pane_mut(id)
            .is_some_and(|pane| pane.session.mouse(input, mouse.modifiers, x, y))
    }

    /// Cells of a terminal window as `(left, top, width, height)`. Frozen output uses
    /// the same area, so nothing moves when a terminal freezes.
    fn terminal_area(&self, window: &Window) -> (usize, usize, usize, usize) {
        (
            window.position.x + self.gutter_width_for_window(window) + 1,
            window.position.y + self.window_content_top(window),
            self.window_content_width(window),
            self.window_content_height(window),
        )
    }

    /// A visible window for `id`, preferring the active one, and its position.
    pub(super) fn terminal_window(&self, id: BufferId) -> Option<(Window, usize)> {
        let index = self.preview_buffer_index(id)?;
        let active = self.window_manager.active_window_id();
        std::iter::once(active)
            .chain(0..self.window_manager.window_count())
            .find_map(|at| {
                let window = self.window_manager.window_at_index(at)?;
                (window.buffer_index == index).then(|| (window.clone(), at))
            })
    }

    /// Opens a terminal below the active window and focuses it.
    pub(super) async fn open_terminal(
        &mut self,
        command: Option<String>,
        screen: &mut RenderBuffer,
    ) -> anyhow::Result<()> {
        self.open_terminal_at(command, Place::Own, screen).await
    }

    /// Opens a terminal in the given place and focuses it.
    pub(super) async fn open_terminal_at(
        &mut self,
        command: Option<String>,
        place: Place,
        screen: &mut RenderBuffer,
    ) -> anyhow::Result<()> {
        let shell = self
            .config
            .terminal
            .shell
            .clone()
            .unwrap_or_else(default_shell);
        let label = command.clone().unwrap_or_else(|| {
            std::path::Path::new(&shell)
                .file_name()
                .map_or(shell.clone(), |name| name.to_string_lossy().into_owned())
        });
        let origin = self.current_focus_target();
        let Some(buffer_id) = self.show_new_terminal(&label, place, command.as_deref()) else {
            return self.render(screen);
        };

        let (_, _, cols, rows) = self.terminal_area(self.window());
        let colors = self.terminal_colors();
        let spawned = TerminalSession::spawn(SpawnOptions {
            shell,
            command: command.clone(),
            cwd: self.statusline_git_cache.working_directory.clone(),
            for_agent: false,
            screen: ScreenOptions {
                cols: u16::try_from(cols).unwrap_or(u16::MAX),
                rows: u16::try_from(rows).unwrap_or(u16::MAX),
                scrollback_lines: self.config.terminal.scrollback_lines,
                colors: colors.clone(),
            },
        });
        match spawned {
            Ok(session) => {
                self.terminals.panes.push(TerminalPane::new(
                    buffer_id, session, command, label, colors,
                ));
                self.terminals.give_handle(buffer_id);
                self.name_terminal(buffer_id);
                self.terminals.return_to = origin;
                self.say_what_is_covered(buffer_id);
                if parse_prefix(&self.config.terminal.prefix).is_none() {
                    self.set_routine_warning(Some(format!(
                        "terminal.prefix {:?} is not usable; using {DEFAULT_PREFIX}",
                        self.config.terminal.prefix
                    )));
                }
            }
            Err(error) => {
                let replaced = self.terminals.replaced.take();
                match replaced.and_then(|id| Some((id, self.preview_buffer_index(id)?))) {
                    Some((id, index)) => {
                        self.select_buffer(index);
                        self.window_mut().wrap |= !self.terminals.is_live(id);
                    }
                    None => {
                        self.update_window_layout(WindowManager::close_window);
                    }
                }
                self.drop_hidden_buffer(buffer_id);
                if let Some(origin) = origin {
                    self.focus_target(&origin);
                }
                self.set_legacy_message(Some(format!("{error:#}")));
            }
        }
        self.render(screen)
    }

    /// Where another terminal goes. Each gets a split while there is room, first beside
    /// other terminals. Then it takes the window of one that has finished, and only then
    /// more from a file. The agent leaves the user's terminals alone.
    pub(super) fn terminal_spot(&self, of_agent: bool, command: Option<&str>) -> Option<Spot> {
        let windows: Vec<_> = (0..self.window_manager.window_count())
            .filter_map(|at| Some((at, self.window_manager.window_at_index(at)?)))
            .filter(|(_, window)| self.window_manager.is_presented(window.id))
            .map(|(at, window)| (at, window, self.window_terminal(window)))
            .collect();
        let pane = |id: &Option<BufferId>| id.and_then(|id| self.terminals.pane(id));
        let area = |window: &Window| window.size.0 * window.size.1;
        let fits_below = |window: &Window, id: &Option<BufferId>| {
            let kept = if id.is_some() {
                MIN_ROWS
            } else {
                MIN_FILE_ROWS
            };
            // The divider takes a row too.
            window.size.1 > kept + MIN_ROWS
        };
        let below = |at: usize| Spot::Split { at, beside: false };

        // The user's own opens where they are.
        let active = self.window_manager.active_window_id();
        let mut here = windows.iter().filter(|(at, ..)| !of_agent && *at == active);
        if here.any(|(_, window, id)| fits_below(window, id)) {
            return Some(below(active));
        }
        let shared = windows
            .iter()
            .filter(|(_, _, id)| pane(id).is_some_and(|pane| !of_agent || pane.agent.is_some()))
            .max_by_key(|(_, window, _)| area(window))
            .and_then(|(at, window, id)| {
                let beside = window.size.0 >= 2 * MIN_COLUMNS;
                let has_room = beside || fits_below(window, id);
                has_room.then_some(Spot::Split { at: *at, beside })
            });
        if shared.is_some() {
            return shared;
        }
        let finished = self
            .terminals
            .panes
            .iter()
            .filter(|pane| pane.is_finished() && (!of_agent || pane.agent.is_some()));
        let window_of = |pane: &TerminalPane| {
            let shows = |id: &Option<BufferId>| *id == Some(pane.buffer_id);
            windows
                .iter()
                .find(|(_, _, id)| shows(id))
                .map(|(at, ..)| *at)
        };
        // Another run of a command replaces the one before.
        let is_other = |pane: &&TerminalPane| {
            pane.agent.is_some() || command.is_none() || pane.command.as_deref() != command
        };
        let mut finished: Vec<_> = finished.collect();
        finished.sort_by_key(is_other);
        if let Some(at) = finished.into_iter().find_map(window_of) {
            return Some(Spot::Finished(at));
        }
        windows
            .iter()
            .filter(|(_, _, id)| id.is_none())
            .max_by_key(|(_, window, _)| area(window))
            .filter(|(_, window, id)| fits_below(window, id))
            .map(|(at, ..)| below(*at))
    }

    /// The window of the terminal used last, for when there is no room for another.
    fn terminal_to_cover(&self, of_agent: bool) -> Option<usize> {
        let mut own: Vec<_> = self
            .terminals
            .panes
            .iter()
            .rev()
            .filter(|pane| pane.agent.is_some() == of_agent)
            .filter(|pane| !of_agent || !pane.user_has_control())
            .collect();
        // Someone may be reading frozen output.
        own.sort_by_key(|pane| pane.is_frozen());
        own.into_iter().find_map(|pane| {
            let (window, at) = self.terminal_window(pane.buffer_id)?;
            self.window_manager.is_presented(window.id).then_some(at)
        })
    }

    /// Gives a terminal its place. Keeps the focus where it is if `behind`.
    fn place_terminal(
        &mut self,
        index: usize,
        of_agent: bool,
        behind: bool,
        command: Option<&str>,
    ) -> bool {
        self.terminals.replaced = None;
        let spot = self.terminal_spot(of_agent, command);
        let (at, beside) = match spot {
            Some(Spot::Split { at, beside }) => (at, beside),
            Some(Spot::Finished(at)) => {
                self.show_in_window(at, index, behind);
                return true;
            }
            None if behind => return false,
            None => {
                let Some(at) = self.terminal_to_cover(of_agent) else {
                    return self.update_window_layout(|w| w.split_horizontal(index));
                };
                let covered = self
                    .window_manager
                    .window_at_index(at)
                    .and_then(|window| self.window_terminal(window));
                self.show_in_window(at, index, behind);
                self.terminals.covered = covered.map(|id| (id, self.current_buffer().id()));
                return true;
            }
        };
        if !self.update_window_layout(|windows| windows.split_behind(at, index, beside)) {
            return false;
        }
        // The smaller window scrolls to keep the cursor in sight.
        let top = self
            .window_manager
            .window_at_index(at)
            .map_or(0, |window| self.window_content_top(window));
        if let Some(window) = self.window_manager.windows_mut().into_iter().nth(at) {
            window.fit_height(window.inner_height().saturating_sub(top));
        }
        if !behind {
            self.set_active_window(at + 1);
        }
        true
    }

    /// Shows a buffer in the window of another terminal.
    pub(super) fn show_in_window(&mut self, at: usize, index: usize, behind: bool) {
        let before = self.window_manager.active_stable_window_id();
        self.set_active_window(at);
        let window = self.window().id;
        let id = self.current_buffer().id();
        self.terminals.replaced = Some(id);
        // Finished output changed how its window wraps.
        let frozen = self
            .terminals
            .pane(id)
            .and_then(|pane| pane.frozen.as_ref());
        if let Some(wrap) = frozen.and_then(|frozen| frozen.previous_wrap.get(&window)) {
            self.window_mut().wrap = *wrap;
        }
        self.select_buffer(index);
        if behind {
            if let Some(at) = before.and_then(|id| self.window_manager.window_index(id)) {
                self.set_active_window(at);
            }
        }
    }

    /// Shows a new terminal buffer. Focuses it unless it opens behind.
    fn show_new_terminal(
        &mut self,
        label: &str,
        place: Place,
        command: Option<&str>,
    ) -> Option<BufferId> {
        let mut buffer = Buffer::readonly_text(terminal_name(label), String::new());
        buffer.terminal = true;
        buffer.set_syntax_selection(SyntaxSelection::Off);
        let buffer_id = buffer.id();
        self.buffer_manager.push_buffer(buffer);
        let index = self.buffer_manager.len() - 1;
        if place != Place::Behind {
            self.panel_manager.focus_editor();
        }
        let is_shown = match place {
            Place::Here => {
                self.select_buffer(index);
                true
            }
            Place::Beside(side) => {
                self.terminals.replaced = None;
                self.update_window_layout(|windows| {
                    // A split puts the new window to the right or below.
                    match side {
                        Direction::Left | Direction::Right => windows.split_vertical(index),
                        Direction::Up | Direction::Down => windows.split_horizontal(index),
                    }?;
                    if matches!(side, Direction::Left | Direction::Up) {
                        windows.swap_adjacent(side);
                    }
                    Some(())
                })
            }
            Place::Own => self.place_terminal(index, /*of_agent*/ false, false, command),
            Place::Split => self.place_terminal(index, /*of_agent*/ true, false, None),
            Place::Behind => self.place_terminal(index, /*of_agent*/ true, true, None),
        };
        if is_shown {
            return Some(buffer_id);
        }
        self.buffer_manager.pop_buffer();
        if place != Place::Behind {
            self.set_legacy_message(Some("No room for a terminal window".to_string()));
        }
        None
    }

    /// Opens a window on the output of a command the agent runs. Gives the screen back
    /// if there is no room.
    // Builds without terminals cannot have a session to pass here.
    #[cfg_attr(
        not(feature = "terminal"),
        allow(unreachable_code, unused_mut, unused_variables)
    )]
    pub(super) fn open_agent_terminal(
        &mut self,
        key: CommandKey,
        label: String,
        session: TerminalSession,
        colors: TerminalColors,
        place: Place,
    ) -> Result<(), Box<TerminalSession>> {
        let origin = self.current_focus_target();
        let Some(buffer_id) = self.show_new_terminal(&label, place, None) else {
            if let Some(origin) = origin {
                self.focus_target(&origin);
            }
            return Err(Box::new(session));
        };
        let mut pane = TerminalPane::new(buffer_id, session, Some(label.clone()), label, colors);
        pane.owned = self.agent_terminals.has(&key);
        self.agent_terminals.note_placed(&key);
        pane.agent = Some(key);
        self.terminals.panes.push(pane);
        self.name_terminal(buffer_id);
        if place == Place::Split {
            self.terminals.return_to = origin;
        }
        Ok(())
    }

    /// Returns to the terminal opened from a command, even if its window was closed.
    pub(super) fn focus_agent_terminal(&mut self, key: &CommandKey) -> bool {
        let Some(id) = self.terminals.agent_pane(key).map(|pane| pane.buffer_id) else {
            return false;
        };
        let origin = self.current_focus_target();
        self.panel_manager.focus_editor();
        if let Some((window, _)) = self.terminal_window(id) {
            self.focus_target(&FocusTarget::Window(window.id));
        } else if !self
            .preview_buffer_index(id)
            .is_some_and(|index| self.place_terminal(index, /*of_agent*/ true, false, None))
        {
            self.set_legacy_message(Some("No room for a terminal window".to_string()));
        }
        self.terminals.return_to = origin;
        true
    }

    /// Tells how to return to a terminal that had to make room for `by`.
    fn say_what_is_covered(&mut self, by: BufferId) {
        let covered = self.terminals.covered.filter(|(_, cover)| *cover == by);
        let Some(pane) = covered.and_then(|(id, _)| self.terminals.pane(id)) else {
            return;
        };
        let message = format!(
            "No room for another split · {} Tab shows {}",
            self.terminal_prefix().0,
            pane.name()
        );
        self.set_legacy_message(Some(message));
    }

    /// Shows the user's next terminal in this window. Hidden ones come first.
    pub(super) fn next_own_terminal(&mut self) {
        let here = self.current_buffer().id();
        let own = self.terminals.panes.iter();
        let mut others: Vec<_> = own
            .filter(|pane| pane.agent.is_none() && pane.buffer_id != here)
            .map(|pane| (self.terminal_window(pane.buffer_id), pane.buffer_id))
            .collect();
        others.sort_by_key(|(window, _)| window.is_some());
        match others.into_iter().next() {
            Some((Some((window, _)), _)) => {
                self.focus_target(&FocusTarget::Window(window.id));
            }
            Some((None, id)) => {
                if let Some(index) = self.preview_buffer_index(id) {
                    self.select_buffer(index);
                }
            }
            None => self.set_legacy_message(Some("There is no other terminal".to_string())),
        }
    }

    /// Jumps to the last used terminal, or back to where the last jump started.
    pub(super) async fn toggle_terminal(
        &mut self,
        screen: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let in_terminal = self.current_buffer().terminal && !self.panel_manager.has_focused_panel();
        if in_terminal {
            self.leave_terminal();
            self.request_diagnostics().await?;
            return self.render(screen);
        }
        // The agent's output is not something to jump to and type in.
        let own = |pane: &&TerminalPane| pane.agent.is_none();
        let last = self.terminals.panes.iter().rfind(own);
        let Some(id) = last.map(|pane| pane.buffer_id) else {
            return self.open_terminal(None, screen).await;
        };
        let origin = self.current_focus_target();
        self.panel_manager.focus_editor();
        if let Some((window, _)) = self.terminal_window(id) {
            self.focus_target(&FocusTarget::Window(window.id));
        } else if let Some(index) = self.preview_buffer_index(id) {
            if self.place_terminal(index, /*of_agent*/ false, false, None) {
                self.say_what_is_covered(id);
            } else {
                self.set_current_buffer(screen, index).await?;
            }
        }
        self.terminals.return_to = origin;
        // Jumping to a terminal means typing in it, even if it was left frozen.
        self.resume_terminal(screen, runtime).await
    }

    pub(super) fn leave_terminal(&mut self) {
        let is_terminal = |editor: &Self, target: &FocusTarget| match target {
            FocusTarget::Panel(_) => false,
            FocusTarget::Window(id) => editor
                .window_manager
                .window(*id)
                .is_none_or(|window| editor.buffer_manager[window.buffer_index].terminal),
        };
        if let Some(target) = self.terminals.return_to.take() {
            if !is_terminal(self, &target) && self.focus_target(&target) {
                return;
            }
        }
        let other = self
            .focus_ring()
            .into_iter()
            .find(|target| matches!(target, FocusTarget::Window(_)) && !is_terminal(self, target));
        if let Some(target) = other {
            self.focus_target(&target);
            return;
        }
        // Only terminals are on screen: show the last file in this window instead.
        let recent = self
            .buffer_manager
            .recent_buffer_ids()
            .rev()
            .filter_map(|id| self.preview_buffer_index(id))
            .chain(0..self.buffer_manager.len())
            .find(|index| !self.buffer_manager[*index].terminal);
        if let Some(index) = recent {
            self.select_buffer(index);
        }
    }

    /// Copies the output into the buffer and hands it to normal-mode commands.
    pub(super) async fn freeze_terminal(
        &mut self,
        screen: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let Some(id) = self.active_live_terminal() else {
            return Ok(());
        };
        if self.mode != Mode::Normal {
            self.execute_enter_mode(Mode::Normal, screen, runtime)
                .await?;
        }
        let transcript = self
            .terminals
            .pane(id)
            .map(|pane| pane.session.transcript());
        match transcript {
            Some(Ok(transcript)) => {
                self.show_transcript(id, transcript);
                let agent = self
                    .terminals
                    .pane(id)
                    .is_some_and(|pane| pane.agent.is_some());
                self.set_legacy_message(Some(
                    if agent {
                        "Output frozen · i follows it again"
                    } else {
                        "Output frozen · i returns to the terminal"
                    }
                    .to_string(),
                ));
            }
            Some(Err(error)) => {
                self.set_legacy_message(Some(format!("Could not read the terminal: {error}")));
            }
            None => {}
        }
        self.render(screen)
    }

    fn show_transcript(&mut self, id: BufferId, transcript: Transcript) {
        let Some(index) = self.preview_buffer_index(id) else {
            return;
        };
        self.buffer_manager[index].replace_generated_text(&transcript.text);
        let last = self.buffer_manager[index].last_navigable_line();
        let (cursor_line, column) = transcript.cursor;
        let line = cursor_line.min(last);
        let areas: HashMap<_, _> = self
            .window_manager
            .windows()
            .into_iter()
            .map(|window| (window.id, self.terminal_area(window).2))
            .collect();
        let mut previous_wrap = HashMap::new();
        for window in self.window_manager.windows_mut() {
            if window.buffer_index != index {
                continue;
            }
            previous_wrap.insert(window.id, window.wrap);
            window.wrap = true;
            window.vleft = 0;
            window.vtop = transcript.top.0.min(line);
            window.skipcol = if window.vtop == transcript.top.0 {
                transcript.top.1 * areas.get(&window.id).copied().unwrap_or(0)
            } else {
                0
            };
            window.cy = line - window.vtop;
            window.cx = column;
        }
        if let Some(pane) = self.terminals.pane_mut(id) {
            pane.cursor = None;
            pane.frozen = Some(Frozen {
                spans: transcript.spans,
                previous_wrap,
            });
        }
        self.layout_cache.borrow_mut().clear();
        if self.current_buffer().id() == id {
            self.refresh_cursor_goal();
        }
    }

    /// Returns a frozen terminal to its program. Closes it if the program is gone.
    pub(super) async fn resume_terminal(
        &mut self,
        screen: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let id = self.current_buffer().id();
        // The agent's terminals wait for the next command instead of closing.
        if let Some(pane) = self.terminals.pane(id).filter(|pane| !pane.owned) {
            if let Some(exit) = pane.exit {
                if exit.keep {
                    self.show_final_output(id);
                    let message = match self.terminals.pane(id) {
                        // The agent can end its turn before the command is done.
                        Some(pane) if pane.agent.is_some() => {
                            format!("No more output from {} · :q closes its window", pane.label)
                        }
                        Some(pane) => {
                            format!("{} has finished · :q closes its window", pane.label)
                        }
                        None => return Ok(()),
                    };
                    self.set_legacy_message(Some(message));
                    return self.render(screen);
                }
                return self.close_terminal(id, screen).await;
            }
        }
        if self.mode != Mode::Normal {
            self.execute_enter_mode(Mode::Normal, screen, runtime)
                .await?;
        }
        if self.thaw(id) {
            self.set_legacy_message(None);
        }
        self.render(screen)
    }

    /// Output frozen while the command still ran misses what came after.
    fn show_final_output(&mut self, id: BufferId) {
        let transcript = self
            .terminals
            .pane(id)
            .map(|pane| pane.session.transcript());
        if let Some(Ok(transcript)) = transcript {
            if transcript.text != self.current_buffer().contents() && self.thaw(id) {
                self.show_transcript(id, transcript);
            }
        }
    }

    /// Drops the frozen copy in the buffer of a terminal, which need not be the active
    /// one. Returns whether there was one.
    pub(super) fn thaw(&mut self, id: BufferId) -> bool {
        let Some(index) = self.preview_buffer_index(id) else {
            return false;
        };
        let frozen = self
            .terminals
            .pane_mut(id)
            .and_then(|pane| pane.frozen.take());
        let Some(frozen) = frozen else {
            return false;
        };
        self.buffer_manager[index].replace_generated_text("");
        for window in self.window_manager.windows_mut() {
            if let Some(wrap) = frozen.previous_wrap.get(&window.id) {
                window.wrap = *wrap;
            }
            if window.buffer_index == index {
                (window.vtop, window.skipcol) = (0, 0);
                (window.cx, window.cy) = (0, 0);
            }
        }
        self.layout_cache.borrow_mut().clear();
        if self.current_buffer().id() == id {
            self.refresh_cursor_goal();
        }
        true
    }

    pub(super) fn send_terminal_prefix(&mut self) {
        let (_, key) = self.terminal_prefix();
        if let Some(id) = self.active_live_terminal() {
            if let Some(pane) = self.terminals.pane_mut(id) {
                pane.session.send_key(&key);
            }
        }
    }

    /// Feeds output to every terminal and repaints the visible ones.
    pub(super) async fn service_terminals(
        &mut self,
        screen: &mut RenderBuffer,
    ) -> anyhow::Result<()> {
        if self.terminals.panes.is_empty() {
            return Ok(());
        }
        self.reconcile_terminals();
        let focused = self.focused_terminal().filter(|_| self.is_focused);
        // The most recently focused terminal is the one the toggle returns to.
        if let Some(at) = focused.and_then(|id| {
            self.terminals
                .panes
                .iter()
                .position(|pane| pane.buffer_id == id)
        }) {
            self.terminals.panes[at..].rotate_left(1);
        }

        // Someone who went elsewhere by themselves needs no way back.
        let here = match self.current_focus_target() {
            Some(FocusTarget::Window(_)) => Some(self.current_buffer().id()),
            _ => None,
        };
        let mut clipboard = None;
        let mut names = Vec::new();
        let mut changed = Vec::new();
        let now = Instant::now();
        let still = self.config.agent.reduced_motion;
        for pane in &mut self.terminals.panes {
            pane.answering &= here == Some(pane.buffer_id);
            pane.session
                .set_focused(focused == Some(pane.buffer_id) && pane.frozen.is_none());
            // What the user types is no news to them.
            let shines = pane.owned && !still && pane.frozen.is_none() && !pane.user_has_control();
            let before = shines.then(|| pane.session.position().cursor.0);
            let pumped = pane.session.pump();
            if pumped.title_changed || pumped.exited.is_some() && pane.owned {
                names.push(pane.buffer_id);
            }
            if pumped.changed {
                pane.last_output = Some(now);
                match before {
                    Some(before) => {
                        let cursor = pane.session.position().cursor;
                        let height = pane.session.size().1.into();
                        pane.ink.wet(before, cursor, height, now);
                    }
                    None => pane.ink.clear(),
                }
                if pane.frozen.is_none() {
                    changed.push(pane.buffer_id);
                }
            }
            if let Some(status) = pumped.exited {
                let failed_start = status.code != 0 && pane.started.elapsed() < FAILED_START;
                pane.exit = Some(Exit {
                    status,
                    keep: pane.command.is_some() || failed_start,
                    announced: false,
                });
            }
            // The user's clipboard is not the agent's to write.
            clipboard = pumped.clipboard.filter(|_| pane.may_copy()).or(clipboard);
        }
        if let Some(text) = clipboard {
            self.write_system_clipboard(&text);
        }
        for pane in &mut self.terminals.panes {
            let key = pane.agent.as_ref().filter(|_| pane.owned);
            let ending = key.and_then(|key| self.agent_watch.ending(key, now, still));
            if pane.errors.is_none() && ending.is_some_and(|ending| ending.failed) {
                let rows = pane.session.rows_where(is_error_line);
                pane.errors = Some(rows.unwrap_or_default());
            }
        }
        for id in names {
            self.name_terminal(id);
            self.terminals.frame_owed = true;
        }
        self.terminals.frame_owed |=
            self.agent_titles_changed(Instant::now()) || self.is_typing_in_terminal();
        self.terminals.frame_owed |= changed
            .into_iter()
            .any(|id| self.terminal_window(id).is_some());

        self.settle_exited_terminals(screen).await?;

        let due = self
            .terminals
            .last_frame
            .is_none_or(|at| at.elapsed() >= FRAME_INTERVAL);
        if self.terminals.frame_owed && due {
            self.terminals.frame_owed = false;
            self.render_editor_windows_frame(screen)?;
            self.terminals.last_frame = Some(Instant::now());
        }
        Ok(())
    }

    /// Forgets terminals whose buffer was deleted, and finished ones nobody can see.
    fn reconcile_terminals(&mut self) {
        let ids: Vec<_> = self
            .terminals
            .panes
            .iter()
            .map(|pane| {
                let key = pane.agent.as_ref().filter(|_| pane.owned);
                let kept = key.is_some_and(|key| self.agent_terminals.has(key));
                let finished = pane.exit.is_some_and(|exit| exit.announced);
                (pane.buffer_id, finished && !kept)
            })
            .collect();
        for (id, finished) in ids {
            let gone = self.terminal_window(id).is_none() && !self.guide_can_bring_back(id);
            if finished && gone {
                self.drop_hidden_buffer(id);
            }
            if self.preview_buffer_index(id).is_none() {
                self.terminals.panes.retain(|pane| pane.buffer_id != id);
            }
        }
    }

    async fn settle_exited_terminals(&mut self, screen: &mut RenderBuffer) -> anyhow::Result<()> {
        // Closing the window under a prompt would move what the prompt acts on.
        if self.has_term() || self.current_dialog.is_some() || self.waiting_key_action.is_some() {
            return Ok(());
        }
        let exited: Vec<_> = self
            .terminals
            .panes
            .iter()
            .filter_map(|pane| Some((pane.buffer_id, pane.frozen.is_some(), pane.exit?)))
            .filter(|(_, _, exit)| !exit.announced)
            .collect();
        for (id, frozen, exit) in exited {
            if !exit.keep {
                // Someone is reading the frozen output. Resuming will close it.
                if !frozen {
                    self.close_terminal(id, screen).await?;
                }
                continue;
            }
            self.keep_finished_output(id, frozen, exit.status);
            self.render(screen)?;
        }
        Ok(())
    }

    fn keep_finished_output(&mut self, id: BufferId, frozen: bool, status: ExitStatus) {
        let Some(pane) = self.terminals.pane_mut(id) else {
            return;
        };
        if let Some(exit) = &mut pane.exit {
            exit.announced = true;
        }
        let message = pane.ending.take().unwrap_or_else(|| match status.code {
            0 => format!("{} finished", pane.label),
            code => format!("{} exited with code {code}", pane.label),
        });
        // Another command may follow in the agent's terminals, so those stay live.
        if !frozen && !pane.owned {
            match pane.session.transcript() {
                Ok(transcript) => self.show_transcript(id, transcript),
                Err(error) => log!("could not keep terminal output: {error}"),
            }
        }
        self.set_legacy_message(Some(message));
    }

    /// Removes a terminal, its buffer and the splits that show it.
    async fn close_terminal(
        &mut self,
        id: BufferId,
        screen: &mut RenderBuffer,
    ) -> anyhow::Result<()> {
        let was_active = self.current_buffer().id() == id;
        let active_window = self.window_manager.active_stable_window_id();
        self.terminals.panes.retain(|pane| pane.buffer_id != id);
        let covered = self.terminals.covered.take_if(|(_, by)| *by == id);
        let covered = covered.and_then(|(id, _)| {
            let is_hidden = self.terminals.pane(id).is_some() && self.terminal_window(id).is_none();
            self.preview_buffer_index(id).filter(|_| is_hidden)
        });
        if let (Some(index), Some((_, at))) = (covered, self.terminal_window(id)) {
            self.show_in_window(at, index, !was_active);
        }
        while let Some((_, at)) = self.terminal_window(id) {
            self.set_active_window(at);
            if !self.update_window_layout(WindowManager::close_window) {
                // The last window stays, showing another buffer.
                return self.delete_current_buffer(screen, /*force*/ true).await;
            }
        }
        self.drop_hidden_buffer(id);
        if !was_active {
            if let Some(at) = active_window.and_then(|id| self.window_manager.window_index(id)) {
                self.set_active_window(at);
            }
        } else if let Some(target) = self.terminals.return_to.take() {
            self.focus_target(&target);
        }
        self.render(screen)
    }

    /// Terminals that quitting or deleting would interrupt.
    pub(super) fn busy_terminals(&self) -> Vec<String> {
        self.terminals
            .panes
            .iter()
            .filter_map(|pane| self.busy_terminal_name(pane.buffer_id))
            .chain(self.agent_watch.busy_commands())
            .collect()
    }

    /// What runs in a terminal. `None` at an idle prompt.
    pub(super) fn busy_terminal_name(&self, id: BufferId) -> Option<String> {
        let pane = self.terminals.pane(id)?;
        if !self.terminal_is_busy(id) {
            return None;
        }
        let title = pane.session.title();
        Some(if pane.command.is_some() || title.is_empty() {
            pane.label.clone()
        } else {
            title.to_string()
        })
    }

    pub(super) fn terminal_is_busy(&self, id: BufferId) -> bool {
        self.terminals
            .pane(id)
            .is_some_and(|pane| pane.exit.is_none() && pane.session.is_busy())
    }

    /// Draws a live terminal. Returns false for every other window.
    pub(super) fn render_terminal_window(
        &mut self,
        screen: &mut RenderBuffer,
        window: &Window,
    ) -> bool {
        let Some(id) = self
            .window_terminal(window)
            .filter(|id| self.terminals.is_live(*id))
        else {
            return false;
        };
        let (left, top, width, height) = self.terminal_area(window);
        // One terminal in several windows fits the smallest, as in tmux.
        let (cols, rows) = self
            .window_manager
            .windows()
            .into_iter()
            .filter(|other| {
                other.buffer_index == window.buffer_index
                    && self.window_manager.is_presented(other.id)
            })
            .map(|other| self.terminal_area(other))
            .fold((width, height), |(cols, rows), (_, _, width, height)| {
                (cols.min(width), rows.min(height))
            });
        let colors = self.terminal_colors();
        let still = self.config.agent.reduced_motion;
        let base = self.theme.style.clone();
        let blank = " ".repeat(window.inner_width());
        for y in top..top + height {
            screen.set_text(window.position.x, y, &blank, &base);
        }
        let Some(pane) = self.terminals.pane_mut(id) else {
            return false;
        };
        if pane.colors != colors {
            pane.session.set_colors(&colors);
            pane.colors = colors;
        }
        let clamp = |size: usize| u16::try_from(size).unwrap_or(u16::MAX);
        let size = pane.session.size();
        pane.session.resize(clamp(cols), clamp(rows));
        if pane.session.size() != size {
            // Wrapping moved every row.
            pane.ink.clear();
            pane.errors = None;
        }
        pane.cursor = pane.session.draw(|x, y, text, style| {
            if x < width && y < height {
                let style = Style {
                    fg: style.fg.or(base.fg),
                    bg: style.bg.or(base.bg),
                    ..style.clone()
                };
                screen.set_text(left + x, top + y, text, &style);
            }
        });
        // The agent's line is at the prompt already. Uncover it letter by letter.
        if let Some(((row, column), shown)) = pane.typing(Instant::now(), still) {
            let position = pane.session.position();
            let place = |at: usize| (row + at / cols, at % cols);
            let end = position.cursor.0 * cols + position.cursor.1;
            let first = column + shown;
            for at in first..end.saturating_sub(row * cols).max(first) {
                let (row, x) = place(at);
                let y = row.checked_sub(position.top).filter(|y| *y < height);
                if let Some(y) = y.filter(|_| x < width) {
                    screen.set_text(left + x, top + y, " ", &base);
                }
            }
            let (row, x) = place(first);
            if let (Some(cursor), Some(y)) = (&mut pane.cursor, row.checked_sub(position.top)) {
                (cursor.x, cursor.y) = (x, y);
            }
        }
        self.render_agent_glow(screen, window);
        true
    }

    /// Screen position of the program's cursor. The outer `None` means that the active
    /// window is not a live terminal; the inner one means that the cursor is hidden.
    pub(super) fn terminal_window_cursor(&self) -> Option<Option<(usize, usize)>> {
        let pane = self.terminals.pane(self.active_live_terminal()?)?;
        let (left, top, width, height) = self.terminal_area(self.window());
        Some(
            pane.cursor
                .filter(|cursor| cursor.x < width && cursor.y < height)
                .map(|cursor| (left + cursor.x, top + cursor.y)),
        )
    }

    pub(super) fn terminal_window_cursor_shape(&self) -> Option<TerminalCursorShape> {
        let pane = self.terminals.pane(self.focused_terminal()?)?;
        Some(pane.cursor?.shape)
    }

    /// Colors of frozen output, relative to the start of line `first`.
    pub(super) fn frozen_terminal_spans(
        &self,
        buffer_index: usize,
        first: usize,
        end: usize,
    ) -> Vec<HighlightSpan> {
        let buffer = &self.buffer_manager[buffer_index];
        let Some(frozen) = self
            .terminals
            .pane(buffer.id())
            .and_then(|pane| pane.frozen.as_ref())
        else {
            return Vec::new();
        };
        let start = buffer.line_range_byte_len(0, first);
        let end = start + buffer.line_range_byte_len(first, end);
        let from = frozen
            .spans
            .partition_point(|(range, _)| range.end <= start);
        frozen.spans[from..]
            .iter()
            .take_while(|(range, _)| range.start < end)
            .enumerate()
            .map(|(order, (range, style))| HighlightSpan {
                start: range.start.saturating_sub(start),
                end: range.end.min(end) - start,
                order,
                priority: range.len(),
                style: style.clone(),
            })
            .collect()
    }

    pub(super) fn terminal_colors(&self) -> TerminalColors {
        TerminalColors {
            foreground: self.theme.style.fg,
            background: self.theme.style.bg,
            ansi: ANSI_THEME_KEYS.map(|key| self.theme.colors.get(key).copied()),
        }
    }
}

impl From<TerminalCursorShape> for crate::config::CursorShape {
    fn from(shape: TerminalCursorShape) -> Self {
        match shape {
            TerminalCursorShape::Block => Self::SteadyBlock,
            TerminalCursorShape::Bar => Self::SteadyBar,
            TerminalCursorShape::Underline => Self::SteadyUnderscore,
        }
    }
}

pub(super) fn terminal_name(title: &str) -> String {
    let title = crate::unicode_utils::truncate_display_width(title.trim(), MAX_NAME_WIDTH);
    format!("terminal: {title}")
}

#[cfg(windows)]
pub(super) fn default_shell() -> String {
    std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string())
}

#[cfg(not(windows))]
pub(super) fn default_shell() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|shell| !shell.is_empty())
        .unwrap_or_else(|| "/bin/sh".to_string())
}

/// Reads a key written the way keymaps write it, such as `Ctrl-w` or `F12`.
///
/// Refuses keys that would make a terminal unusable: characters without a modifier,
/// Escape, Enter and similar, and `Ctrl-\`, which detaches from a Red session.
pub(crate) fn parse_prefix(name: &str) -> Option<(String, KeyEvent)> {
    let mut modifiers = KeyModifiers::NONE;
    let mut rest = name.trim();
    while let Some((modifier, key)) = rest.split_once('-').filter(|(_, key)| !key.is_empty()) {
        modifiers |= match modifier.to_ascii_lowercase().as_str() {
            "ctrl" => KeyModifiers::CONTROL,
            "alt" => KeyModifiers::ALT,
            "super" => KeyModifiers::SUPER,
            _ => return None,
        };
        rest = key;
    }
    let mut characters = rest.chars();
    let code = match (characters.next()?, characters.next()) {
        (c, None) => KeyCode::Char(c.to_ascii_lowercase()),
        _ if rest.eq_ignore_ascii_case("space") => KeyCode::Char(' '),
        ('F' | 'f', Some(_)) => {
            KeyCode::F(rest[1..].parse().ok().filter(|n| (1..=24).contains(n))?)
        }
        _ => return None,
    };
    let detaches = modifiers == KeyModifiers::CONTROL && matches!(code, KeyCode::Char('\\' | '4'));
    if detaches || (modifiers.is_empty() && !matches!(code, KeyCode::F(_))) {
        return None;
    }
    let key = KeyEvent::new(code, modifiers);
    Some((Editor::key_string_for_event(&Event::Key(key))?, key))
}

#[cfg(all(test, unix, feature = "terminal"))]
#[path = "terminal_windows_tests.rs"]
mod tests;
