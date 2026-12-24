//! Commands the agent runs in Red's own terminals.
//!
//! The provider decides whether a command may run and carries its bytes. Red owns the
//! terminal, so Follow and windows show it like any other command, and what the agent
//! reads comes from the same screen the user sees. A command outlives the call and the
//! turn that started it, unless the user stops the turn while the agent waits for it.

use super::{agent_watch::CommandKey, *};
use crate::{
    agent_backend::{
        ids::SessionId,
        types::{AgentProgram, CommandEvent, CommandOutcome, TerminalCommand},
    },
    agent_tools::{presentation::label, terminal as tools, EditorToolCall, PendingEditorTool},
    embedded_terminal::{ExitStatus, ScreenOptions, SpawnOptions, TerminalSession},
    workspace_access::resolve_agent_tool_path_kind,
};

const RUNNING_LIMIT: usize = 8;
const RUNS_KEPT: usize = 32;
/// Quiet time after which text left of the cursor counts as a question.
const ASKS_AFTER: Duration = Duration::from_secs(2);
/// How long `stop_terminal` waits for the last output.
const STOP_WAIT: Duration = Duration::from_secs(5);
const OUTPUT_BYTES: usize = 24 * 1024;
/// Lines kept from the start of a long result, where the first error often is.
const HEAD_LINES: usize = 40;
const UNSAVED_FILES: usize = 20;
/// Size of a terminal nobody has looked at yet.
const UNSEEN_SIZE: (usize, usize) = (100, 30);

#[derive(Default)]
pub(super) struct AgentTerminals {
    /// Oldest first.
    runs: Vec<Run>,
    started: usize,
}

struct Run {
    key: CommandKey,
    line: String,
    started: Instant,
    end: Option<Ended>,
    /// Ended on purpose, so its exit code says nothing.
    stopping: bool,
    waiters: Vec<Waiter>,
    /// The user had control at the last look.
    controlled: bool,
    /// The user returned control and the agent has not been told.
    returned: bool,
    /// Output time the last look for a question was about, and what it found.
    question: Option<(Instant, bool)>,
}

struct Ended {
    /// `None` if it was stopped.
    code: Option<u32>,
    elapsed: Duration,
    output: String,
}

/// A tool call that has not been answered.
struct Waiter {
    reply: EditorToolReply,
    until: Instant,
    lines: usize,
    /// It started the command, so it also learns what the command could not see.
    first: bool,
}

impl Run {
    fn is_asking(&self) -> bool {
        self.end.is_none() && self.question.is_some_and(|(_, asks)| asks)
    }
}

impl AgentTerminals {
    fn find(&self, session: &SessionId, id: &str) -> anyhow::Result<&CommandKey> {
        self.runs
            .iter()
            .map(|run| &run.key)
            .find(|key| key.session == session.as_str() && key.id == id)
            .ok_or_else(|| anyhow::anyhow!("no terminal {id:?} in this conversation"))
    }

    fn run_mut(&mut self, key: &CommandKey) -> Option<&mut Run> {
        self.runs.iter_mut().find(|run| run.key == *key)
    }

    pub(super) fn has(&self, key: &CommandKey) -> bool {
        self.runs.iter().any(|run| run.key == *key)
    }

    fn running(&self) -> impl DoubleEndedIterator<Item = &Run> {
        self.runs.iter().filter(|run| run.end.is_none())
    }

    pub(super) fn latest_asking(&self) -> Option<&CommandKey> {
        let asking = self.runs.iter().rfind(|run| run.is_asking());
        asking.map(|run| &run.key)
    }

    pub(super) fn is_asking(&self, key: &CommandKey) -> bool {
        self.runs
            .iter()
            .any(|run| run.key == *key && run.is_asking())
    }

    pub(super) fn latest_running(&self) -> Option<&CommandKey> {
        self.running().next_back().map(|run| &run.key)
    }
}

/// Whether text a program stopped after reads like a question.
fn is_question(text: &str) -> bool {
    let text = text.trim_end().to_lowercase();
    let is_interpreter = text.ends_with('>') && text.len() <= 12;
    // As in "package name: (red)", unlike a count or a percentage.
    let offers_default = text.ends_with(')')
        && text.rsplit_once(['(']).is_some_and(|(before, default)| {
            before.contains([':', '?'])
                && default.contains(char::is_alphabetic)
                && !default.contains(['%', '/'])
        });
    is_interpreter
        || offers_default
        || text.ends_with(['?', ':'])
        || [
            "[y/n]",
            "(y/n)",
            "yes/no",
            "password",
            "passphrase",
            "press enter",
            "press any key",
        ]
        .iter()
        .any(|part| text.contains(part))
}

/// The end of `text`, after a few lines from its start if `head` allows them.
/// Returns whether anything is missing.
fn clip(text: &str, lines: usize, head: usize) -> (String, bool) {
    let text = text.trim_end();
    let all: Vec<_> = text.lines().collect();
    if all.len() <= lines && text.len() <= OUTPUT_BYTES {
        return (text.to_string(), false);
    }
    let mut left = OUTPUT_BYTES;
    let mut fits = |line: &&&str| {
        let fits = line.len() < left;
        left -= if fits { line.len() + 1 } else { 0 };
        fits
    };
    let start = all.iter().take(head).take_while(&mut fits).count();
    let rest = &all[start..];
    let end = rest
        .iter()
        .rev()
        .take(lines.saturating_sub(start))
        .take_while(&mut fits)
        .count();
    let mut clipped = all[..start].to_vec();
    let missing = rest.len() - end;
    let marker = format!("[{missing} lines not shown]");
    if missing > 0 {
        clipped.push(&marker);
    }
    clipped.extend(&rest[missing..]);
    (clipped.join("\n"), missing > 0)
}

impl Editor {
    /// Handles a call to one of the terminal tools. Most are answered later.
    pub(super) fn dispatch_agent_terminal(&mut self, tool: PendingEditorTool) {
        self.dispatch_agent_terminal_at(tool, Instant::now());
    }

    pub(super) fn dispatch_agent_terminal_at(&mut self, tool: PendingEditorTool, now: Instant) {
        let PendingEditorTool { request, response } = tool;
        if !self.agent_manager.tool_is_live(&request, &response) {
            let _ = response.send(Err("inactive agent turn".to_string()));
            return;
        }
        let session = request.session_id;
        let found = |editor: &Self, id: &str| editor.agent_terminals.find(&session, id).cloned();
        let (key, wait, lines, first) = match request.call {
            EditorToolCall::RunInTerminal {
                command,
                directory,
                wait_seconds,
            } => (
                self.start_agent_run(&session, command, directory.as_deref(), now),
                tools::wait(wait_seconds, tools::RUN_WAIT),
                tools::READ_LINES,
                true,
            ),
            EditorToolCall::ReadTerminal {
                terminal_id,
                wait_seconds,
                lines,
            } => (
                found(self, &terminal_id),
                tools::wait(wait_seconds, Duration::ZERO),
                lines
                    .unwrap_or(tools::READ_LINES)
                    .clamp(1, tools::MAX_READ_LINES),
                false,
            ),
            EditorToolCall::StopTerminal { terminal_id } => {
                let mut key = found(self, &terminal_id);
                if let Ok(found) = &key {
                    if self.user_controls(&found.clone()) {
                        key = Err(anyhow::anyhow!(
                            "the user has control of this terminal; leave it to them"
                        ));
                    } else {
                        self.stop_agent_run(&found.clone());
                    }
                }
                (key, STOP_WAIT, tools::READ_LINES, false)
            }
            _ => return,
        };
        let key = match key {
            Ok(key) => key,
            Err(error) => {
                let _ = response.send(Err(format!("{error:#}")));
                return;
            }
        };
        if let Some(run) = self.agent_terminals.run_mut(&key) {
            run.waiters.push(Waiter {
                reply: response,
                until: now + wait,
                lines,
                first,
            });
        }
    }

    // Builds without terminals cannot have a session to pass here.
    #[cfg_attr(
        not(feature = "terminal"),
        allow(unreachable_code, unused_mut, unused_variables)
    )]
    fn start_agent_run(
        &mut self,
        session: &SessionId,
        command: String,
        directory: Option<&str>,
        now: Instant,
    ) -> anyhow::Result<CommandKey> {
        let running: Vec<_> = self
            .agent_terminals
            .running()
            .map(|run| run.key.id.as_str())
            .collect();
        anyhow::ensure!(
            running.len() < RUNNING_LIMIT,
            "too many commands are running; stop one of {} first",
            running.join(", ")
        );
        let root = self
            .agent_manager
            .root()
            .ok_or_else(|| anyhow::anyhow!("no agent workspace is active"))?;
        let directory = resolve_agent_tool_path_kind(
            root,
            directory.unwrap_or("."),
            /*is_dir*/ true,
            self.config.agent.allow_sensitive_paths,
        )?;
        anyhow::ensure!(
            directory.is_dir(),
            "{} is not a directory",
            directory.display()
        );
        let size = self.agent_watch_size().unwrap_or(UNSEEN_SIZE);
        let clamp = |size: usize| u16::try_from(size).unwrap_or(u16::MAX);
        let options = ScreenOptions {
            cols: clamp(size.0),
            rows: clamp(size.1),
            scrollback_lines: self.config.terminal.scrollback_lines,
            colors: self.terminal_colors(),
        };
        let program = self.agent_manager.agents_mut().run_in_terminal(
            session,
            TerminalCommand {
                command: command.clone(),
                directory: directory.clone(),
                cols: options.cols,
                rows: options.rows,
            },
        )?;
        let screen = match program {
            AgentProgram::RunByProvider(process) => {
                let mut screen = TerminalSession::screen(&options)?;
                screen.attach(process);
                screen
            }
            AgentProgram::RunByRed => TerminalSession::spawn(SpawnOptions {
                shell: tools::shell(),
                command: Some(command.clone()),
                cwd: directory.clone(),
                screen: options.clone(),
                for_agent: true,
            })?,
        };
        self.agent_terminals.started += 1;
        let key = CommandKey {
            session: session.as_str().to_string(),
            id: format!("terminal-{}", self.agent_terminals.started),
        };
        self.agent_watch.start_owned(
            key.clone(),
            &command,
            directory.to_string_lossy().into_owned(),
            screen,
            size,
            options.colors,
            now,
        );
        let runs = &mut self.agent_terminals.runs;
        if runs.len() >= RUNS_KEPT {
            if let Some(at) = runs.iter().position(|run| run.end.is_some()) {
                runs.remove(at);
            }
        }
        runs.push(Run {
            key: key.clone(),
            line: label(&command, 48),
            started: now,
            end: None,
            stopping: false,
            waiters: Vec::new(),
            controlled: false,
            returned: false,
            question: None,
        });
        Ok(key)
    }

    /// The terminal of a command, in the preview or in a window.
    fn agent_run_session(&mut self, key: &CommandKey) -> Option<&mut TerminalSession> {
        match self.terminals.agent_pane(key) {
            Some(pane) => Some(pane.session_mut()),
            None => self.agent_watch.owned_session(key),
        }
    }

    fn stop_agent_run(&mut self, key: &CommandKey) {
        if let Some(run) = self.agent_terminals.run_mut(key) {
            if run.end.is_some() {
                return;
            }
            run.stopping = true;
        }
        if let Some(session) = self.agent_run_session(key) {
            session.stop();
        }
    }

    /// Follows the agent's commands and answers the calls that wait for them.
    pub(super) fn service_agent_terminals(&mut self) {
        self.service_agent_terminals_at(Instant::now());
    }

    pub(super) fn service_agent_terminals_at(&mut self, now: Instant) {
        let keys: Vec<_> = self
            .agent_terminals
            .runs
            .iter()
            .filter(|run| run.end.is_none() || !run.waiters.is_empty())
            .map(|run| run.key.clone())
            .collect();
        for key in keys {
            // Red runs some commands itself, so they do not end with the conversation.
            let session = SessionId::from_raw(key.session.clone());
            if !self.agent_manager.agents_mut().is_connected(&session) {
                self.stop_agent_run(&key);
            }
            self.follow_agent_run(&key, now);
            self.answer_agent_run(&key, now);
        }
    }

    fn follow_agent_run(&mut self, key: &CommandKey, now: Instant) {
        if self
            .agent_terminals
            .run_mut(key)
            .is_none_or(|run| run.end.is_some())
        {
            return;
        }
        let still = self.config.agent.reduced_motion;
        // `service_terminals` has already read what a window shows.
        let (exit, last_output) = if let Some(pane) = self.terminals.agent_pane(key) {
            (pane.exit_status(), pane.last_output())
        } else if let Some(state) = self.agent_watch.pump_owned(key, now, still) {
            state
        } else {
            // The user deleted its buffer, which ended it.
            self.end_agent_run(key, None, now);
            return;
        };
        if let Some(ExitStatus { code }) = exit {
            self.end_agent_run(key, Some(code), now);
            return;
        }
        let Some(last_output) = last_output else {
            return;
        };
        self.agent_watch.note_output(key, last_output);
        if self.user_controls(key) {
            // Whatever it asks now, the user is there to answer.
            self.agent_watch.set_asking(key, false);
            if let Some(run) = self.agent_terminals.run_mut(key) {
                run.question = None;
            }
            return;
        }
        let seen = self
            .agent_terminals
            .run_mut(key)
            .and_then(|run| run.question);
        if seen.is_some_and(|(at, _)| at == last_output) {
            return;
        }
        let is_quiet = now.saturating_duration_since(last_output) >= ASKS_AFTER;
        let asks = is_quiet
            && self
                .agent_run_session(key)
                .and_then(|session| session.prompt())
                .is_some_and(|text| is_question(&text));
        let Some(run) = self.agent_terminals.run_mut(key) else {
            return;
        };
        run.question = is_quiet.then_some((last_output, asks));
        let line = run.line.clone();
        self.agent_watch.set_asking(key, asks);
        if asks {
            self.set_quiet_message(Some(format!("{line} needs you · Alt-t answers it")));
        }
    }

    fn end_agent_run(&mut self, key: &CommandKey, code: Option<u32>, now: Instant) {
        let output = self
            .agent_run_session(key)
            .and_then(|session| session.transcript().ok())
            .map_or_else(String::new, |transcript| transcript.text);
        let Some(run) = self.agent_terminals.run_mut(key) else {
            return;
        };
        let code = code.filter(|_| !run.stopping);
        // Only what a result can show is worth keeping.
        let (output, _) = clip(&output, tools::MAX_READ_LINES, HEAD_LINES);
        run.end = Some(Ended {
            code,
            elapsed: now.saturating_duration_since(run.started),
            output,
        });
        let outcome = match code {
            None => CommandOutcome::Cancelled,
            Some(0) => CommandOutcome::Passed,
            Some(code) => CommandOutcome::Failed(Some(code.into())),
        };
        self.agent_watch.set_asking(key, false);
        self.agent_command_event_at(
            &key.session,
            CommandEvent::Finished {
                id: key.id.clone(),
                output: None,
                outcome,
                elapsed: None,
            },
            now,
        );
    }

    fn answer_agent_run(&mut self, key: &CommandKey, now: Instant) {
        let controlled = self.user_controls(key);
        let Some(run) = self.agent_terminals.run_mut(key) else {
            return;
        };
        let changed_hands = std::mem::replace(&mut run.controlled, controlled) != controlled;
        if changed_hands {
            run.returned = !controlled;
        }
        let waiting = run.waiters.len();
        run.waiters.retain(|waiter| !waiter.reply.is_expired());
        if run.waiters.len() < waiting && run.end.is_none() && !controlled {
            // The user stopped the turn while the agent waited for this command.
            self.stop_agent_run(key);
            return;
        }
        // The agent hears about a change of hands right away.
        let is_settled = run.end.is_some() || run.is_asking() || changed_hands;
        let mut due = Vec::new();
        for waiter in std::mem::take(&mut run.waiters) {
            if is_settled || now >= waiter.until {
                due.push(waiter);
            } else {
                run.waiters.push(waiter);
            }
        }
        for waiter in due {
            let result = self.agent_run_report(key, waiter.lines, waiter.first, now);
            let _ = waiter.reply.send(Ok(result));
        }
    }

    fn agent_run_report(
        &mut self,
        key: &CommandKey,
        lines: usize,
        first: bool,
        now: Instant,
    ) -> Value {
        let live = self
            .agent_run_session(key)
            .map(|session| session.transcript());
        let controlled = self.user_controls(key);
        let unsaved = if first {
            self.unsaved_agent_files()
        } else {
            Vec::new()
        };
        let Some(run) = self.agent_terminals.run_mut(key) else {
            return Value::Null;
        };
        let (status, text, elapsed) = match &run.end {
            Some(end) if end.code.is_none() => ("stopped", end.output.clone(), end.elapsed),
            Some(end) => ("exited", end.output.clone(), end.elapsed),
            None => {
                let text = live
                    .and_then(Result::ok)
                    .map_or_else(String::new, |transcript| transcript.text);
                let elapsed = now.saturating_duration_since(run.started);
                ("running", text, elapsed)
            }
        };
        let (output, truncated) = clip(&text, lines, if first { HEAD_LINES } else { 0 });
        let mut report = json!({
            "ok": true,
            "terminal_id": key.id,
            "status": status,
            "elapsed_ms": elapsed.as_millis() as u64,
            "output": output,
            "output_truncated": truncated,
        });
        if let Some(code) = run.end.as_ref().and_then(|end| end.code) {
            report["exit_code"] = json!(code);
        }
        if controlled {
            report["user_has_control"] = json!(true);
            report["note"] = json!("The user took control and may type here. You cannot stop the command until they return it. Use read_terminal with wait_seconds to wait for that.");
        } else if std::mem::take(&mut run.returned) {
            report["note"] = json!("The user had control and returned it. The output shows what they did, so go on from there.");
        }
        if run.is_asking() {
            report["waiting_for_input"] = json!(true);
        }
        if !unsaved.is_empty() {
            report["unsaved_files"] = json!(unsaved);
        }
        report
    }

    /// Open files whose text differs from what a command reads on disk.
    fn unsaved_agent_files(&self) -> Vec<String> {
        let Some(root) = self.agent_manager.root() else {
            return Vec::new();
        };
        self.buffer_manager
            .iter()
            .filter(|buffer| buffer.is_dirty())
            .filter_map(|buffer| normalized_file_path(buffer.file.as_deref()?).ok())
            .filter(|path| {
                self.config.agent.allow_sensitive_paths || !agent_context_path_is_sensitive(path)
            })
            .filter_map(|path| Some(path.strip_prefix(root).ok()?.to_string_lossy().into_owned()))
            .take(UNSAVED_FILES)
            .collect()
    }

    /// Mentions what a finished turn left running.
    pub(super) fn announce_agent_runs(&mut self, session: &str) {
        let running: Vec<_> = self
            .agent_terminals
            .running()
            .filter(|run| run.key.session == session)
            .map(|run| run.line.as_str())
            .collect();
        if !running.is_empty() {
            let message = format!("Still running: {} · Alt-t opens it", running.join(", "));
            self.set_quiet_message(Some(message));
        }
    }

    /// Ends every command of a conversation that is going away, or of all of them.
    pub(super) fn stop_agent_runs(&mut self, session: Option<&str>) {
        let keys: Vec<_> = self
            .agent_terminals
            .running()
            .map(|run| run.key.clone())
            .filter(|key| session.is_none_or(|session| key.session == session))
            .collect();
        for key in &keys {
            self.stop_agent_run(key);
        }
    }

    pub(super) fn forget_agent_runs(&mut self) {
        self.stop_agent_runs(None);
        self.agent_terminals.runs.clear();
    }
}

#[cfg(all(test, feature = "terminal"))]
#[path = "agent_terminals_tests.rs"]
mod tests;
