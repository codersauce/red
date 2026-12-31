//! The user's own terminals, shared with an agent.
//!
//! An agent sees nothing of them until the user mentions one, as in `@shell`, or agrees
//! when it asks. Reading and running commands are separate. While the agent may run
//! commands the user's keys stay out, so the two never type over each other. Red types
//! only whole lines, only at an idle prompt, and presses Enter once the prompt shows
//! exactly the line that was asked for. Taking the terminal back is one key.

use super::{
    agent_terminals::{clip, is_question, Waiter, ASKS_AFTER, HEAD_LINES},
    terminal_windows::TerminalPane,
    *,
};
use crate::{
    agent_backend::ids::SessionId,
    agent_tools::{
        presentation::label,
        terminal::{self as tools, TerminalAccess, OWN},
        EditorToolCall, EditorToolRequest, PendingEditorTool,
    },
    ui::{Confirmation, ConfirmationChoice},
};

const TAKEN_BACK: &str = "the user took the terminal back before the command ran";
/// Time for a line to appear at the prompt letter by letter, before Enter.
const TYPING: Duration = Duration::from_millis(400);
/// Time a shell gets to show the line that was put at its prompt.
const ECHO_WAIT: Duration = Duration::from_secs(2);
/// A prompt redraws after Ctrl-C.
const CLEARING: Duration = Duration::from_millis(150);
/// Further time for a slow one. Some shells show nothing new, if their line was empty.
const SLOW_PROMPT: Duration = Duration::from_secs(1);
/// Quiet time after which a shell that does not report the end of a command is done.
const SETTLED: Duration = Duration::from_millis(500);
/// A program can print the mark that ends a command. The shell's own comes right after.
const LAST_MARK: Duration = Duration::from_millis(30);

/// A terminal of the user's that a conversation may use.
#[derive(Debug)]
pub(super) struct Share {
    session: String,
    pub(super) access: TerminalAccess,
}

/// The latest command an agent ran in a terminal of the user's.
pub(super) struct Job {
    line: String,
    /// The shell that the line was checked for.
    read_for: Option<String>,
    /// What the prompt said before the line.
    prompt: Option<String>,
    /// Row and text of the prompt when Ctrl-C cleared it.
    cleared: Option<(usize, String)>,
    step: Step,
    started: Instant,
    waiters: Vec<Waiter>,
    asking: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    /// Until then, the shell clears what the user left at its prompt.
    Clearing(Instant),
    /// The line is at the prompt, which started at this row and column.
    Typed(Instant, (usize, usize)),
    /// Runs since then. The shell had reported this many ended commands before.
    Running(Instant, u64),
    Ended {
        code: Option<u32>,
        elapsed: Duration,
    },
}

impl Drop for Job {
    /// Closing the terminal ends the job, and the agent still gets an answer.
    fn drop(&mut self) {
        for waiter in self.waiters.drain(..) {
            let _ = waiter
                .reply
                .send(Err("the user's terminal was closed".to_string()));
        }
    }
}

impl Job {
    fn is_running(&self) -> bool {
        !matches!(self.step, Step::Ended { .. })
    }

    fn has_started(&self) -> bool {
        !matches!(self.step, Step::Clearing(_) | Step::Typed(..))
    }
}

#[derive(Default)]
pub(super) struct SharedTerminals {
    /// Terminals an agent may not ask for again before the user's next message.
    declined: Vec<(String, BufferId)>,
}

/// Names after `@` in what the user wrote.
fn mentions(text: &str) -> impl Iterator<Item = &str> {
    text.match_indices(OWN).filter_map(|(at, _)| {
        let is_word = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_');
        let before = text[..at].chars().next_back();
        if before.is_some_and(|c| is_word(c) || c == '.') {
            return None;
        }
        let name = &text[at + 1..];
        let end = name.find(|c| !is_word(c)).unwrap_or(name.len());
        // `@shell/tools` is a package.
        let is_package = name[end..].starts_with('/');
        let name = name[..end].trim_end_matches('-');
        (!is_package && !name.is_empty()).then_some(name)
    })
}

/// Replaces each `@name` in a text with what `replace` returns for the name.
pub(super) fn replace_mentions(text: &str, replace: impl Fn(&str) -> String) -> String {
    let mut result = String::with_capacity(text.len());
    let mut done = 0;
    for name in mentions(text) {
        let start = name.as_ptr() as usize - text.as_ptr() as usize;
        result.push_str(&text[done..start - OWN.len_utf8()]);
        result.push_str(&replace(name));
        done = start + name.len();
    }
    result.push_str(&text[done..]);
    result
}

/// A text to quote, which mentions no terminal.
pub(super) fn without_mentions(text: &str) -> String {
    let mut text = text.to_string();
    // Each round takes one `@` off a name, and there can be more in front of it.
    while mentions(&text).next().is_some() {
        text = replace_mentions(&text, str::to_string);
    }
    text
}

/// The sign a prompt ends with, such as `$`. The folder before it can change.
fn prompt_sign(prompt: &Option<String>) -> Option<char> {
    prompt.as_ref()?.trim_end().chars().next_back()
}

/// A path as the user would write it.
fn folder(path: &Path) -> String {
    let home = crate::utils::home_dir();
    match home.and_then(|home| path.strip_prefix(home).ok().map(Path::to_path_buf)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

impl TerminalPane {
    fn is_shared_with(&self, session: &str) -> Option<TerminalAccess> {
        let share = self.share.as_ref()?;
        (share.session == session).then_some(share.access)
    }

    /// Whether the shell waits at its prompt for the next command.
    fn is_idle(&self) -> bool {
        self.exit_status().is_none()
            && self.is_shell()
            && !self.session.is_busy()
            && !self.session.is_in_command()
            && self.job.as_ref().is_none_or(|job| !job.is_running())
    }

    /// Whether what a program prints here may write the user's clipboard. After an agent's
    /// command it may not, even once the user has the terminal back, because something
    /// the command left in the background can still print.
    pub(super) fn may_copy(&self) -> bool {
        let share = self.share.as_ref();
        let is_handed_over = share.is_some_and(|share| share.access == TerminalAccess::Run);
        self.agent.is_none() && !is_handed_over && !self.agent_ran
    }

    /// Called before the user's Enter. At the prompt it starts a command of their own, and
    /// anywhere else it may only answer the agent's. When in doubt it is the agent's: a
    /// command counts as running until the shell was seen at its prompt again.
    pub(super) fn note_enter(&mut self) {
        let is_running = self.job.as_ref().is_some_and(Job::is_running);
        let is_at_prompt = !is_running && !self.session.is_busy() && !self.session.is_in_command();
        self.agent_ran &= !is_at_prompt;
    }

    /// What the title says about the agent's command.
    pub(super) fn job_status(&self, now: Instant) -> (&'static str, String) {
        let Some(job) = &self.job else {
            return ("◇", "Ready".to_string());
        };
        let line = label(&job.line, 24);
        match job.step {
            Step::Clearing(_) | Step::Typed(..) => ("◆", line),
            Step::Running(..) if job.asking.is_some() => ("◆", "Needs you".to_string()),
            Step::Running(at, _) => {
                let elapsed = now.saturating_duration_since(at);
                let elapsed = super::agent_watch::seconds(elapsed, false);
                ("◆", format!("{line} · {elapsed}"))
            }
            Step::Ended { code, .. } => {
                let mark = match code {
                    Some(0) => "✓",
                    Some(_) => "✗",
                    None => "◇",
                };
                (mark, line)
            }
        }
    }

    /// Where the line at the prompt starts, and how many of its columns to show yet.
    pub(super) fn typing(&self, now: Instant, still: bool) -> Option<((usize, usize), usize)> {
        let job = self.job.as_ref().filter(|_| !still)?;
        let Step::Typed(at, from) = job.step else {
            return None;
        };
        let spent = now.saturating_duration_since(at).min(TYPING);
        let columns = display_width(&job.line);
        Some((
            from,
            columns * spent.as_millis() as usize / TYPING.as_millis() as usize,
        ))
    }

    fn end_job(&mut self, code: Option<u32>, now: Instant) {
        if let Some(job) = self.job.as_mut().filter(|job| job.is_running()) {
            job.step = Step::Ended {
                code,
                elapsed: now.saturating_duration_since(job.started),
            };
            job.asking = None;
        }
    }

    fn fail_job(&mut self, reason: &str) {
        self.refuse_waiters(reason);
        self.job = None;
    }

    fn refuse_waiters(&mut self, reason: &str) {
        for waiter in self.job.iter_mut().flat_map(|job| job.waiters.drain(..)) {
            let _ = waiter.reply.send(Err(reason.to_string()));
        }
    }

    /// Drops a command that is not running yet, and its text at the prompt.
    fn drop_waiting_job(&mut self, reason: &str) {
        match self.job.as_ref().map(|job| job.step) {
            Some(Step::Typed(..)) => self.session.interrupt(),
            Some(Step::Clearing(_)) => {}
            _ => return,
        }
        self.fail_job(reason);
    }

    /// Moves the agent's command along.
    fn step_job(&mut self, now: Instant, still: bool) -> anyhow::Result<()> {
        let last_output = self.last_output();
        let is_shell_free = !self.session.is_busy();
        let Some(job) = &mut self.job else {
            return Ok(());
        };
        let since = |at| now.saturating_duration_since(at);
        match job.step {
            Step::Clearing(until) => {
                let from = self.session.position().cursor;
                let is_clear = job.cleared.as_ref().is_none_or(|(row, text)| {
                    let prompt = self.session.prompt();
                    prompt.is_some_and(|prompt| from.0 != *row || !prompt.starts_with(text))
                });
                if now >= until && (is_clear || now >= until + SLOW_PROMPT) {
                    job.prompt = self.session.prompt();
                    self.session.enter_command(&job.line);
                    job.step = Step::Typed(now, from);
                }
            }
            Step::Typed(at, from) => {
                let shown = self.session.text_since(from)?;
                let is_there = shown == job.line;
                if is_there && (still || since(at) >= TYPING) {
                    let is_changed =
                        job.read_for.is_some() && job.read_for != self.session.shell_name();
                    if is_changed {
                        self.session.interrupt();
                        anyhow::bail!("another shell runs there now, so nothing ran; try again");
                    }
                    let (done, _) = self.session.commands_done();
                    self.session.submit_command()?;
                    self.agent_ran = true;
                    job.step = Step::Running(now, done);
                } else if !is_there && since(at) >= ECHO_WAIT {
                    // Whatever the shell made of it is not what was asked for.
                    self.session.interrupt();
                    anyhow::bail!(
                        "the user's shell did not take the command as written, so nothing ran"
                    );
                }
            }
            Step::Running(at, before) => {
                let (done, code) = self.session.commands_done();
                let quiet = last_output.map_or(since(at), |last| since(last.max(at)));
                let text = self.session.prompt();
                let asks = text.as_deref().is_some_and(is_question);
                // A shell can ask by itself, with `read`, and only its marks tell for sure
                // that it waits for a command. Without them it has to look like it: the same
                // prompt, or one that ends alike while the shell edits its line.
                let is_back = !self.session.has_marks()
                    && is_shell_free
                    && text.is_some()
                    && (text == job.prompt
                        || !asks
                            && self.session.edits_line()
                            && prompt_sign(&text) == prompt_sign(&job.prompt));
                let is_last = |at| now.saturating_duration_since(at) >= LAST_MARK;
                if done > before && is_shell_free && self.session.last_done().is_some_and(is_last) {
                    self.end_job(code, now);
                } else if is_back && quiet >= SETTLED {
                    self.end_job(None, now);
                } else {
                    let asks = asks && quiet >= ASKS_AFTER;
                    job.asking = asks.then(|| job.asking.unwrap_or(now));
                }
            }
            Step::Ended { .. } => {}
        }
        Ok(())
    }
}

impl Editor {
    /// Whether a call is about a terminal of the user's, or asks for one.
    pub(super) fn is_about_own_terminal(call: &EditorToolCall) -> bool {
        match call {
            EditorToolCall::ListTerminals {} | EditorToolCall::RequestTerminal { .. } => true,
            EditorToolCall::ReadTerminal { terminal, .. }
            | EditorToolCall::StopTerminal { terminal }
            | EditorToolCall::RunInTerminal {
                terminal: Some(terminal),
                ..
            } => terminal.starts_with(OWN),
            _ => false,
        }
    }

    pub(super) fn dispatch_own_terminal(&mut self, tool: PendingEditorTool, now: Instant) {
        if let EditorToolCall::RequestTerminal { .. } = tool.request.call {
            return self.request_own_terminal(tool, now);
        }
        let PendingEditorTool { request, response } = tool;
        let session = request.session_id.as_str();
        let (id, wait, lines, first) = match request.call {
            EditorToolCall::ListTerminals {} => {
                let _ = response.send(Ok(self.list_terminals(session, now)));
                return;
            }
            EditorToolCall::RunInTerminal {
                command,
                terminal,
                directory,
                wait_seconds,
                read_for,
            } => (
                self.run_in_own_terminal(
                    session,
                    &terminal.unwrap_or_default(),
                    (command, read_for),
                    directory.as_deref(),
                    now,
                ),
                tools::wait(wait_seconds, tools::RUN_WAIT),
                tools::READ_LINES,
                true,
            ),
            EditorToolCall::ReadTerminal {
                terminal,
                wait_seconds,
                lines,
            } => (
                self.shared_terminal(session, &terminal, TerminalAccess::Read),
                tools::wait(wait_seconds, Duration::ZERO),
                lines
                    .unwrap_or(tools::READ_LINES)
                    .clamp(1, tools::MAX_READ_LINES),
                false,
            ),
            EditorToolCall::StopTerminal { terminal } => (
                self.stop_own_terminal(session, &terminal),
                Duration::from_secs(5),
                tools::READ_LINES,
                false,
            ),
            _ => return,
        };
        let waiter = Waiter {
            reply: response,
            until: now + wait,
            lines,
            first,
        };
        let pane = match id {
            Ok(id) => self.terminals.pane_mut(id),
            Err(error) => {
                let _ = waiter.reply.send(Err(format!("{error:#}")));
                return;
            }
        };
        let Some(pane) = pane else {
            return;
        };
        match pane.job.as_mut().filter(|job| job.is_running()) {
            Some(job) => job.waiters.push(waiter),
            None => {
                let report = Self::own_report(pane, lines, first, now);
                let _ = waiter.reply.send(report.map_err(|error| error.to_string()));
            }
        }
    }

    fn own_terminal(&self, name: &str) -> anyhow::Result<BufferId> {
        let handle = name.trim_start_matches(OWN);
        self.terminals.own_terminal(handle).ok_or_else(|| {
            anyhow::anyhow!("the user has no terminal {name:?}; list_terminals names them")
        })
    }

    fn shared_terminal(
        &self,
        session: &str,
        name: &str,
        needed: TerminalAccess,
    ) -> anyhow::Result<BufferId> {
        let id = self.own_terminal(name)?;
        let access = self
            .terminals
            .pane(id)
            .and_then(|pane| pane.is_shared_with(session));
        anyhow::ensure!(
            access >= Some(needed),
            "the user has not agreed to this; ask with request_terminal, and only if they mean this terminal"
        );
        Ok(id)
    }

    fn run_in_own_terminal(
        &mut self,
        session: &str,
        name: &str,
        (command, read_for): (String, Option<String>),
        directory: Option<&str>,
        now: Instant,
    ) -> anyhow::Result<BufferId> {
        let id = self.shared_terminal(session, name, TerminalAccess::Run)?;
        let command = command.trim().to_string();
        tools::check_typed_command(&command)?;
        anyhow::ensure!(
            directory.is_none(),
            "a command in the user's shell runs in the folder the shell is in; leave out directory"
        );
        let Some(pane) = self.terminals.pane_mut(id) else {
            anyhow::bail!("{name} was closed");
        };
        anyhow::ensure!(
            pane.is_idle(),
            "{name} is busy; wait for it with read_terminal"
        );
        let mut ready = now;
        let mut cleared = None;
        // A `read` of the shell's own would take the command as its answer.
        if pane.session.was_typed_in() || !pane.session.edits_line() {
            // What was typed stays in sight, above the new prompt.
            let row = pane.session.position().cursor.0;
            cleared = Some((row, pane.session.prompt().unwrap_or_default()));
            pane.session.interrupt();
            ready += CLEARING;
        }
        pane.job = Some(Job {
            line: command,
            read_for,
            prompt: None,
            cleared,
            step: Step::Clearing(ready),
            started: now,
            waiters: Vec::new(),
            asking: None,
        });
        Ok(id)
    }

    fn stop_own_terminal(&mut self, session: &str, name: &str) -> anyhow::Result<BufferId> {
        let id = self.shared_terminal(session, name, TerminalAccess::Run)?;
        if let Some(pane) = self.terminals.pane_mut(id) {
            anyhow::ensure!(
                pane.job.as_ref().is_some_and(Job::is_running),
                "you have no command running in {name}"
            );
            if pane.job.as_ref().is_some_and(Job::has_started) {
                pane.session.interrupt();
            } else {
                pane.drop_waiting_job("the command was stopped before it ran");
            }
        }
        Ok(id)
    }

    fn list_terminals(&self, session: &str, now: Instant) -> Value {
        let own: Vec<_> = self
            .terminals
            .own_terminals()
            .map(|pane| {
                let access = match pane.is_shared_with(session) {
                    None => "none",
                    Some(TerminalAccess::Read) => "read",
                    Some(TerminalAccess::Run) => "run",
                };
                json!({
                    "terminal": pane.name(),
                    "folder": pane.folder().map(|path| folder(&path)),
                    "shell": pane.session.shell_name(),
                    "status": if pane.is_idle() { "idle" } else { "busy" },
                    "access": access,
                })
            })
            .collect();
        json!({
            "ok": true,
            "yours": self.agent_terminals.list(session, now),
            "the_users": own,
        })
    }

    fn own_report(
        pane: &TerminalPane,
        lines: usize,
        first: bool,
        now: Instant,
    ) -> anyhow::Result<Value> {
        let text = if first {
            pane.session.output()?
        } else {
            pane.session.transcript()?.text
        };
        let (output, truncated) = clip(&text, lines, if first { HEAD_LINES } else { 0 });
        let mut report = json!({
            "ok": true,
            "terminal": pane.name(),
            "folder": pane.folder().map(|path| folder(&path)),
            "status": if pane.is_idle() { "idle" } else { "busy" },
            "output": output,
            "output_truncated": truncated,
        });
        let Some(job) = &pane.job else {
            return Ok(report);
        };
        report["command"] = json!(job.line);
        let elapsed = match job.step {
            Step::Ended { code, elapsed } => {
                report["status"] = json!("exited");
                match code {
                    Some(code) => report["exit_code"] = json!(code),
                    None => {
                        report["note"] =
                            json!("This shell does not report exit codes. Judge by the output.");
                    }
                }
                elapsed
            }
            _ => {
                report["status"] = json!("running");
                now.saturating_duration_since(job.started)
            }
        };
        report["elapsed_ms"] = json!(elapsed.as_millis() as u64);
        if job.asking.is_some() {
            report["waiting_for_input"] = json!(true);
        }
        let can_run = pane
            .share
            .as_ref()
            .is_some_and(|share| share.access == TerminalAccess::Run);
        if !can_run {
            report["user_has_control"] = json!(true);
            report["note"] = json!("The user took the terminal back. You can still read it.");
        }
        Ok(report)
    }

    /// Follows commands in the user's terminals and answers the calls that wait.
    pub(super) fn service_shared_terminals_at(&mut self, now: Instant) {
        let still = self.config.agent.reduced_motion;
        let ids: Vec<_> = self
            .terminals
            .shared_terminals()
            .map(TerminalPane::buffer_id)
            .collect();
        for id in ids {
            let Some(pane) = self.terminals.pane_mut(id) else {
                continue;
            };
            let session = pane.share.as_ref().map(|share| share.session.clone());
            let is_over = session.is_some_and(|session| {
                let session = SessionId::from_raw(session);
                !self.agent_manager.agents_mut().is_connected(&session)
            });
            if is_over {
                self.end_share(id);
                continue;
            }
            let Some(pane) = self.terminals.pane_mut(id) else {
                continue;
            };
            if pane.exit_status().is_some() {
                pane.fail_job("the user's shell ended");
                self.end_share(id);
                continue;
            }
            let is_stopped = pane
                .job
                .as_ref()
                .is_some_and(|job| job.waiters.iter().any(|waiter| waiter.reply.is_expired()));
            if is_stopped {
                pane.drop_waiting_job("the user stopped the turn before the command ran");
            }
            if let Err(error) = pane.step_job(now, still) {
                pane.fail_job(&format!("{error:#}"));
            }
            if pane.share.is_none() {
                // Nobody waits for it any more, but the user's next command does.
                if pane.job.as_ref().is_some_and(|job| !job.is_running()) {
                    pane.job = None;
                }
                continue;
            }
            let name = pane.name();
            let Some(job) = &mut pane.job else {
                continue;
            };
            let waiting = job.waiters.len();
            job.waiters.retain(|waiter| !waiter.reply.is_expired());
            let has_control = pane.share.as_ref().map(|share| share.access);
            if job.waiters.len() < waiting && job.is_running() {
                // The user stopped the turn while the agent waited for this command.
                if has_control == Some(TerminalAccess::Run) {
                    pane.session.interrupt();
                }
                continue;
            }
            let is_settled = !job.is_running()
                || job.asking.is_some()
                || has_control != Some(TerminalAccess::Run);
            // Until the command starts, stopping the turn has to reach it.
            let has_started = job.has_started();
            let asks_now = job.asking == Some(now);
            let mut due = Vec::new();
            for waiter in std::mem::take(&mut job.waiters) {
                if is_settled || has_started && now >= waiter.until {
                    due.push(waiter);
                } else {
                    job.waiters.push(waiter);
                }
            }
            for waiter in due {
                let report = Self::own_report(pane, waiter.lines, waiter.first, now);
                let _ = waiter.reply.send(report.map_err(|error| error.to_string()));
            }
            if asks_now {
                let prefix = self.terminal_prefix().0;
                self.set_quiet_message(Some(format!(
                    "{name} needs you · {prefix} Enter in it takes it back"
                )));
            }
        }
    }

    /// Whether a line is appearing at a prompt, which takes a frame for every step.
    pub(super) fn is_typing_in_terminal(&self) -> bool {
        self.terminals.own_terminals().any(|pane| {
            pane.job
                .as_ref()
                .is_some_and(|job| matches!(job.step, Step::Typed(..)))
        })
    }

    fn agent_name(&self) -> &'static str {
        self.agent_manager.agents().kind().name()
    }

    /// The user's terminals that a message names with `@`.
    pub(super) fn terminals_named_in(&self, text: &str) -> Vec<BufferId> {
        let mut named = Vec::new();
        for name in mentions(text) {
            let found = match (self.terminals.own_terminal(name), name) {
                // Either of these also means the terminal used last.
                (None, "terminal" | "shell") => self.terminals.latest_own(),
                (None, _) => self
                    .terminals
                    .own_shell_called(name)
                    .map(|it| it.buffer_id()),
                (found, _) => found,
            };
            if let Some(id) = found.filter(|id| !named.contains(id)) {
                named.push(id);
            }
        }
        named
    }

    /// The user said something new, so the agent may ask again for what they declined.
    pub(super) fn allow_terminal_requests(&mut self) {
        self.shared_terminals.declined.clear();
    }

    /// Those of `named` that this conversation can get, and what the agent should know
    /// about them.
    pub(super) fn terminals_to_share(
        &self,
        session: &str,
        named: &[BufferId],
    ) -> (Vec<BufferId>, String) {
        let mut note = String::new();
        let mut shared = Vec::new();
        for &id in named {
            let Some(pane) = self.terminals.pane(id) else {
                continue;
            };
            if pane.share.as_ref().is_some_and(|it| it.session != session) {
                continue;
            }
            let text = pane.session.transcript().map(|transcript| transcript.text);
            let (end, _) = clip(&text.unwrap_or_default(), 60, 0);
            let place = pane
                .folder()
                .map_or_else(String::new, |path| format!(" in {}", folder(&path)));
            note.push_str(&format!(
                "\n\nThe user mentioned {name}, a terminal of their own{place}. If you have read_terminal, it may read more of it, and request_terminal asks to run commands in it. It ends with:\n{end}\n",
                name = pane.name(),
            ));
            shared.push(id);
        }
        (shared, note)
    }

    /// Shares what a message names, now that the agent has it.
    pub(super) fn share_named_terminals(&mut self, session: &str, named: &[BufferId]) {
        let mut names = Vec::new();
        for &id in named {
            if self
                .share_terminal(id, session, TerminalAccess::Read)
                .is_ok()
            {
                names.extend(self.terminals.pane(id).map(TerminalPane::name));
            }
        }
        if !names.is_empty() {
            // Its window may be hidden, so its title is not enough.
            let agent = self.agent_name();
            self.set_quiet_message(Some(format!("{agent} can read {}", names.join(", "))));
        }
    }

    /// Lets a conversation use a terminal. It never loses access it already has.
    fn share_terminal(
        &mut self,
        id: BufferId,
        session: &str,
        access: TerminalAccess,
    ) -> anyhow::Result<()> {
        let Some(pane) = self.terminals.pane_mut(id) else {
            anyhow::bail!("the terminal was closed");
        };
        if let Some(share) = &pane.share {
            anyhow::ensure!(
                share.session == session,
                "another conversation uses this terminal"
            );
            if share.access >= access {
                return Ok(());
            }
        }
        pane.share = Some(Share {
            session: session.to_string(),
            access,
        });
        pane.handoff = Some(Instant::now());
        if access == TerminalAccess::Run {
            pane.session.set_read_only(true);
        }
        self.name_terminal(id);
        Ok(())
    }

    fn end_share(&mut self, id: BufferId) {
        let Some(pane) = self.terminals.pane_mut(id) else {
            return;
        };
        pane.drop_waiting_job(TAKEN_BACK);
        pane.share = None;
        pane.handoff = None;
        pane.session.set_read_only(false);
        // What still runs is followed to its end, so that an answer the user types is not
        // taken for a command of their own.
        pane.refuse_waiters("the user took the terminal back");
        if !pane.job.as_ref().is_some_and(Job::is_running) {
            pane.job = None;
        }
        self.name_terminal(id);
    }

    /// Takes one step back: from running commands to reading, and from reading to none.
    pub(super) fn take_own_terminal_back(&mut self, id: BufferId) {
        let agent = self.agent_name();
        let prefix = self.terminal_prefix().0;
        let Some(pane) = self.terminals.pane_mut(id) else {
            return;
        };
        let name = pane.name();
        let Some(share) = &mut pane.share else {
            return;
        };
        let message = if share.access == TerminalAccess::Run {
            share.access = TerminalAccess::Read;
            pane.drop_waiting_job(TAKEN_BACK);
            pane.session.set_read_only(false);
            pane.handoff = Some(Instant::now());
            self.name_terminal(id);
            format!("{name} is yours again · {agent} can still read it · {prefix} Enter stops that")
        } else {
            self.end_share(id);
            self.agent_pane.forget_terminal(id);
            format!("{agent} can no longer read {name}")
        };
        self.set_legacy_message(Some(message));
    }

    /// Asks the user, unless there is nothing to ask.
    fn request_own_terminal(&mut self, tool: PendingEditorTool, now: Instant) {
        let EditorToolRequest {
            session_id, call, ..
        } = &tool.request;
        let EditorToolCall::RequestTerminal { terminal, access } = call else {
            return;
        };
        let session = session_id.as_str().to_string();
        let id = self.own_terminal(terminal);
        let answer = match &id {
            Err(error) => Some(Err(error.to_string())),
            Ok(id) => {
                let pane = self.terminals.pane(*id);
                let shared = pane.and_then(|pane| pane.is_shared_with(&session));
                let taken = pane.is_some_and(|pane| pane.share.is_some()) && shared.is_none();
                if shared >= Some(*access) {
                    Some(Ok(self.access_report(*id, now)))
                } else if taken {
                    Some(Err("another conversation uses this terminal".to_string()))
                } else if self.shared_terminals.declined.contains(&(session, *id)) {
                    Some(Ok(declined_terminal()))
                } else {
                    None
                }
            }
        };
        match answer {
            Some(answer) => {
                let _ = tool.response.send(answer);
            }
            None => self.hold_native_approval(tool),
        }
    }

    fn access_report(&self, id: BufferId, now: Instant) -> Value {
        let pane = self.terminals.pane(id);
        let report = pane.map(|pane| Self::own_report(pane, tools::READ_LINES, false, now));
        let mut report = report.and_then(Result::ok).unwrap_or_default();
        let access = pane
            .and_then(|pane| pane.share.as_ref())
            .map(|share| share.access);
        report["access"] = json!(access);
        report
    }

    /// The question about a terminal, for the approval the editor holds.
    pub(super) fn own_terminal_dialog(
        &self,
        id: uuid::Uuid,
        terminal: &str,
        access: TerminalAccess,
    ) -> Option<Confirmation> {
        let pane = self.terminals.pane(self.own_terminal(terminal).ok()?)?;
        let agent = self.agent_name();
        let (name, prefix) = (pane.name(), self.terminal_prefix().0);
        // What matters most comes first: a small window cuts the end off.
        let mut message = match access {
            TerminalAccess::Read => format!("Let {agent} read your terminal {name}?"),
            TerminalAccess::Run => format!(
                "Let {agent} use your terminal {name}?\n\nHand over: it runs commands there as you, without a sandbox, until you press {prefix} Enter."
            ),
        };
        message.push_str("\n\nLet it read: it sees all the text there, earlier output included.");
        if let Some(path) = pane.folder() {
            message.push_str(&format!("\n\nFolder: {}", folder(&path)));
        }
        let answer = |access| Action::AgentTerminalAccess { id, access };
        let mut choices = vec![
            ConfirmationChoice::new("Decline", Some('n'), answer(None)),
            ConfirmationChoice::new("Let it read", None, answer(Some(TerminalAccess::Read))),
        ];
        if access == TerminalAccess::Run {
            choices.push(ConfirmationChoice::new(
                "Hand over",
                None,
                answer(Some(TerminalAccess::Run)),
            ));
        }
        Some(Confirmation::new_choices(
            self,
            super::agent_edit_decision::APPROVAL_TITLE,
            message,
            choices,
            0,
            0,
        ))
    }

    /// Carries out what the user answered. Returns what to tell the agent.
    pub(super) fn answer_own_terminal(
        &mut self,
        session: &str,
        terminal: &str,
        access: Option<TerminalAccess>,
    ) -> Result<Value, String> {
        let id = self
            .own_terminal(terminal)
            .map_err(|error| error.to_string())?;
        let Some(access) = access else {
            let entry = (session.to_string(), id);
            self.shared_terminals.declined.push(entry);
            return Ok(declined_terminal());
        };
        self.share_terminal(id, session, access)
            .map_err(|error| error.to_string())?;
        if access == TerminalAccess::Run {
            self.show_own_terminal(id);
        }
        Ok(self.access_report(id, Instant::now()))
    }

    /// Commands in a terminal nobody sees would be a surprise, so show it. The user stays
    /// where they are.
    fn show_own_terminal(&mut self, id: BufferId) {
        if self.terminal_window(id).is_some() {
            return;
        }
        let origin = self.current_focus_target();
        self.panel_manager.focus_editor();
        if let Some(index) = self.preview_buffer_index(id) {
            self.update_window_layout(|windows| windows.split_horizontal(index));
        }
        if let Some(origin) = origin {
            self.focus_target(&origin);
        }
    }
}

fn declined_terminal() -> Value {
    json!({
        "ok": false,
        "declined": true,
        "error": "The user declined. Do not ask for this terminal again unless they bring it up."
    })
}

#[cfg(all(test, unix, feature = "terminal"))]
#[path = "shared_terminals_tests.rs"]
mod tests;
