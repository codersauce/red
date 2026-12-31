//! Commands the agent runs in Red's own terminals.
//!
//! The provider decides whether a command may run and carries its bytes. Red owns the
//! terminal, so Follow and windows show it like any other command, and what the agent
//! reads comes from the same screen the user sees. A command outlives the call and the
//! turn that started it, unless the user stops the turn while the agent waits for it.
//!
//! A terminal has a name and outlives its commands. The next one with that name runs on
//! the same screen, below a line that ends the last one, but in a shell of its own.

use super::{agent_watch::CommandKey, *};
use crate::{
    agent_backend::{
        ids::SessionId,
        types::{AgentProgram, CommandEvent, CommandOutcome, TerminalCommand},
    },
    agent_tools::{presentation::label, terminal as tools, EditorToolCall, PendingEditorTool},
    embedded_terminal::{ExitStatus, ScreenOptions, SpawnOptions, TerminalColors, TerminalSession},
    workspace_access::resolve_agent_tool_path_kind,
};

const RUNNING_LIMIT: usize = 8;
/// Terminals of one conversation. Another name takes over the one idle the longest.
const TERMINALS_KEPT: usize = 4;
const DEFAULT_NAME: &str = "main";
/// Starts and ends the line that Red puts below a command that ended.
const RULE: &str = "──";
/// Quiet time after which text left of the cursor counts as a question.
pub(super) const ASKS_AFTER: Duration = Duration::from_secs(2);
/// Quiet time after which a server has printed where it can be reached.
const ADDRESS_AFTER: Duration = Duration::from_millis(300);
/// How long `stop_terminal` waits for the last output.
const STOP_WAIT: Duration = Duration::from_secs(5);
const OUTPUT_BYTES: usize = 24 * 1024;
/// Lines kept from the start of a long result, where the first error often is.
pub(super) const HEAD_LINES: usize = 40;
const UNSAVED_FILES: usize = 20;
/// Size of a terminal nobody has looked at yet.
const UNSEEN_SIZE: (usize, usize) = (100, 30);

#[derive(Default)]
pub(super) struct AgentTerminals {
    /// The latest command of each terminal, in the order the terminals were opened.
    runs: Vec<Run>,
    /// Terminals that had a window. One the user closed does not open by itself again.
    placed: Vec<CommandKey>,
    /// A screen on its way to the preview.
    fresh: Option<(TerminalSession, TerminalColors)>,
}

struct Run {
    key: CommandKey,
    line: String,
    directory: PathBuf,
    /// The user opened a shell of their own between two commands.
    yours: bool,
    /// The command before the user's shell, which the agent may still want to read.
    before: Option<(String, Ended)>,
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
    /// Output time of the last look for an address.
    looked: Option<Instant>,
    /// Where a server says it can be reached on this computer.
    address: Option<String>,
}

struct Ended {
    /// `None` if it was stopped.
    code: Option<u32>,
    at: Instant,
    elapsed: Duration,
    output: String,
}

/// A tool call that has not been answered.
pub(super) struct Waiter {
    pub(super) reply: EditorToolReply,
    pub(super) until: Instant,
    pub(super) lines: usize,
    /// It started the command, so it also learns what the command could not see.
    pub(super) first: bool,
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
            .ok_or_else(|| anyhow::anyhow!("this conversation has no terminal {id:?}"))
    }

    fn run_mut(&mut self, key: &CommandKey) -> Option<&mut Run> {
        self.runs.iter_mut().find(|run| run.key == *key)
    }

    pub(super) fn has(&self, key: &CommandKey) -> bool {
        self.runs.iter().any(|run| run.key == *key)
    }

    pub(super) fn note_placed(&mut self, key: &CommandKey) {
        let runs = &self.runs;
        self.placed
            .retain(|key| runs.iter().any(|run| run.key == *key));
        if self.has(key) && !self.was_placed(key) {
            self.placed.push(key.clone());
        }
    }

    pub(super) fn was_placed(&self, key: &CommandKey) -> bool {
        self.placed.contains(key)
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
        let running = self.running().filter(|run| !run.yours);
        running.max_by_key(|run| run.started).map(|run| &run.key)
    }

    /// Terminals of the same conversation, itself included.
    pub(super) fn siblings(&self, key: &CommandKey) -> Vec<CommandKey> {
        let same = |run: &&Run| run.key.session == key.session;
        let keys = self.runs.iter().filter(same).map(|run| run.key.clone());
        keys.collect()
    }

    pub(super) fn address(&self, key: &CommandKey) -> Option<&str> {
        let run = self.runs.iter().find(|run| run.key == *key)?;
        run.address.as_deref().filter(|_| run.end.is_none())
    }

    pub(super) fn directory(&self, key: &CommandKey) -> Option<PathBuf> {
        let run = self.runs.iter().find(|run| run.key == *key)?;
        Some(run.directory.clone())
    }

    /// The terminals of a conversation, for the agent.
    pub(super) fn list(&self, session: &str, now: Instant) -> Vec<Value> {
        let mine = self.runs.iter().filter(|run| run.key.session == session);
        mine.map(|run| {
            let status = match &run.end {
                Some(_) => "idle",
                None if run.yours => "the user works in it",
                None => "busy",
            };
            let since = now.saturating_duration_since(run.started);
            json!({
                "terminal": run.key.id,
                "status": status,
                "last_command": run.line,
                "started_seconds_ago": since.as_secs(),
            })
        })
        .collect()
    }

    pub(super) fn is_yours(&self, key: &CommandKey) -> bool {
        self.runs.iter().any(|run| run.key == *key && run.yours)
    }

    fn put(&mut self, run: Run) {
        match self.runs.iter_mut().find(|other| other.key == run.key) {
            Some(last) => *last = run,
            None => self.runs.push(run),
        }
    }

    /// Finds the terminal for a command, and the one to rename for it, if any.
    fn claim(
        &self,
        session: &SessionId,
        name: Option<&str>,
    ) -> anyhow::Result<(CommandKey, Option<CommandKey>)> {
        let mine: Vec<_> = self
            .runs
            .iter()
            .filter(|run| run.key.session == session.as_str())
            .collect();
        let named = |name: &str| mine.iter().find(|run| run.key.id == name);
        let is_free = |name: &str| named(name).is_none_or(|run| run.end.is_some());
        let id = match name {
            Some(name) => tools::check_name(name)?.to_string(),
            None => std::iter::once(DEFAULT_NAME.to_string())
                .chain((2..).map(|number| format!("{DEFAULT_NAME}-{number}")))
                .find(|name| is_free(name))
                .unwrap_or_default(),
        };
        if let Some(run) = named(&id).filter(|run| run.end.is_none()) {
            if run.yours {
                anyhow::bail!("the user is working in terminal {id} themselves; use another name");
            }
            anyhow::bail!(
                "terminal {id} is still running `{}`; wait for it with read_terminal, end it with stop_terminal, or use another name",
                run.line
            );
        }
        let key = CommandKey {
            session: session.as_str().to_string(),
            id,
        };
        if named(&key.id).is_some() || mine.len() < TERMINALS_KEPT {
            return Ok((key, None));
        }
        let idle = mine
            .iter()
            .filter_map(|run| Some((run.end.as_ref()?.at, &run.key)))
            .min_by_key(|(at, _)| *at);
        let Some((_, oldest)) = idle else {
            let names: Vec<_> = mine.iter().map(|run| run.key.id.as_str()).collect();
            anyhow::bail!(
                "all {TERMINALS_KEPT} terminals are busy; stop one of {} first",
                names.join(", ")
            );
        };
        Ok((key, Some(oldest.clone())))
    }
}

/// Whether text a program stopped after reads like a question.
pub(super) fn is_question(text: &str) -> bool {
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
pub(super) fn clip(text: &str, lines: usize, head: usize) -> (String, bool) {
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

/// The line that ends a command in its terminal.
fn chapter_end(line: &str, code: Option<u32>, elapsed: Duration, columns: u16) -> String {
    let (sign, result) = match code {
        None => ("–", "stopped · ".to_string()),
        Some(0) => ("✓", String::new()),
        Some(code) => ("✗", format!("exit {code} · ")),
    };
    let elapsed = super::agent_watch::seconds(elapsed, true);
    let rest = format!(" · {result}{elapsed} {RULE}");
    let room = usize::from(columns).saturating_sub(display_width(&rest) + 6);
    format!("{RULE} {sign} {}{rest}", label(line, room.clamp(8, 60)))
}

pub(super) fn is_chapter_end(line: &str) -> bool {
    let words = line
        .strip_prefix(RULE)
        .and_then(|line| line.strip_suffix(RULE));
    words.is_some_and(|line| {
        [" ✓ ", " ✗ ", " – "]
            .iter()
            .any(|sign| line.starts_with(sign))
    })
}

/// The first address on this computer that a server printed.
fn local_address(text: &str) -> Option<String> {
    const HOSTS: [&str; 4] = ["localhost:", "127.0.0.1:", "0.0.0.0:", "[::1]:"];
    text.split_whitespace().find_map(|word| {
        let at = word.find("http")?;
        let (scheme, rest) = word[at..].split_once("://")?;
        if !matches!(scheme, "http" | "https") {
            return None;
        }
        let rest = HOSTS.iter().find_map(|host| rest.strip_prefix(host))?;
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        let port: u16 = rest[..digits].parse().ok()?;
        let path: String = rest[digits..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || "/_-.".contains(*c))
            .collect();
        let path = path.trim_end_matches('.');
        let path = if path.starts_with('/') { path } else { "" };
        Some(format!("{scheme}://localhost:{port}{path}"))
    })
}

impl Editor {
    /// Handles a call to one of the terminal tools. Most are answered later.
    pub(super) fn dispatch_agent_terminal(&mut self, tool: PendingEditorTool) {
        self.dispatch_agent_terminal_at(tool, Instant::now());
    }

    pub(super) fn dispatch_agent_terminal_at(&mut self, tool: PendingEditorTool, now: Instant) {
        if Self::is_about_own_terminal(&tool.request.call)
            && self
                .agent_manager
                .tool_is_live(&tool.request, &tool.response)
        {
            return self.dispatch_own_terminal(tool, now);
        }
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
                terminal,
                directory,
                wait_seconds,
                ..
            } => (
                self.start_agent_run(
                    &session,
                    command,
                    terminal.as_deref(),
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
                found(self, &terminal),
                tools::wait(wait_seconds, Duration::ZERO),
                lines
                    .unwrap_or(tools::READ_LINES)
                    .clamp(1, tools::MAX_READ_LINES),
                false,
            ),
            EditorToolCall::StopTerminal { terminal } => {
                let mut key = found(self, &terminal);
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
        name: Option<&str>,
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
        let (key, renamed) = self.agent_terminals.claim(session, name)?;
        let last = renamed.as_ref().unwrap_or(&key).clone();
        // Whoever still waits for the last command hears about that one.
        self.answer_agent_run(&last, now);
        let size = match self.agent_run_session(&last) {
            Some(session) => (session.size().0.into(), session.size().1.into()),
            None => self.agent_watch_size().unwrap_or(UNSEEN_SIZE),
        };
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
        if let Some(from) = renamed {
            self.rename_agent_terminal(&from, &key);
        }
        self.open_page(&key, &options, |screen| match program {
            AgentProgram::RunByProvider(process) => {
                screen.attach(process);
                Ok(())
            }
            AgentProgram::RunByRed => screen.run(&SpawnOptions {
                shell: tools::shell(),
                command: Some(command.clone()),
                cwd: directory.clone(),
                screen: options.clone(),
                for_agent: true,
            }),
        })?;
        self.agent_run_started(key.clone(), &command, directory, /*yours*/ false, now);
        Ok(key)
    }

    /// Starts a program on a clean page of a terminal, in the window that shows it or on
    /// a screen for the preview.
    fn open_page(
        &mut self,
        key: &CommandKey,
        options: &ScreenOptions,
        start: impl FnOnce(&mut TerminalSession) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let window = self.terminals.agent_pane(key).map(|pane| pane.buffer_id());
        if let Some(id) = window.filter(|id| self.terminal_window(*id).is_some()) {
            let Some(pane) = self.terminals.pane_mut(id) else {
                return Ok(());
            };
            pane.session_mut().begin()?;
            return start(pane.session_mut());
        }
        let last = match window {
            Some(id) => {
                let session = self.terminals.take_pane(id);
                self.drop_hidden_buffer(id);
                session
            }
            None => self.agent_watch.take_owned(key),
        };
        let mut screen = match last {
            Some(screen) => screen,
            None => TerminalSession::screen(options)?,
        };
        screen.begin()?;
        screen.set_colors(&options.colors);
        start(&mut screen)?;
        self.agent_terminals.fresh = Some((screen, options.colors.clone()));
        Ok(())
    }

    /// Notes what runs in a terminal now, everywhere it is shown.
    fn agent_run_started(
        &mut self,
        key: CommandKey,
        command: &str,
        directory: PathBuf,
        yours: bool,
        now: Instant,
    ) {
        let screen = self.agent_terminals.fresh.take();
        self.agent_watch.start_owned(
            key.clone(),
            command,
            directory.to_string_lossy().into_owned(),
            screen,
            now,
        );
        let line = label(command, 48);
        let last = self.agent_terminals.run_mut(&key).filter(|_| yours);
        let before = last.and_then(|run| Some((run.line.clone(), run.end.take()?)));
        self.agent_terminals.put(Run {
            key: key.clone(),
            line: line.clone(),
            directory,
            yours,
            before,
            started: now,
            end: None,
            stopping: false,
            waiters: Vec::new(),
            controlled: yours,
            returned: false,
            question: None,
            looked: None,
            address: None,
        });
        let Some(pane) = self.terminals.agent_pane(&key) else {
            return;
        };
        pane.restart(line);
        let id = pane.buffer_id();
        // Do not pull text away from someone who reads or searches it.
        let is_read = pane.is_frozen() && self.current_buffer().id() == id;
        if !is_read {
            self.thaw(id);
        }
        self.name_terminal(id);
    }

    fn rename_agent_terminal(&mut self, from: &CommandKey, to: &CommandKey) {
        self.agent_watch.rename(from, to);
        if let Some(pane) = self.terminals.agent_pane(from) {
            pane.agent = Some(to.clone());
        }
        if let Some(run) = self.agent_terminals.run_mut(from) {
            run.key = to.clone();
        }
    }

    /// Opens the user's shell in an agent terminal that has nothing to do. The agent sees
    /// it, and gets the terminal back once the shell ends.
    pub(super) fn open_own_shell(&mut self, key: &CommandKey) -> anyhow::Result<()> {
        let now = Instant::now();
        self.answer_agent_run(key, now);
        let directory = self
            .agent_terminals
            .directory(key)
            .filter(|directory| directory.is_dir())
            .unwrap_or_else(|| self.statusline_git_cache.working_directory.clone());
        let options = ScreenOptions {
            cols: UNSEEN_SIZE.0 as u16,
            rows: UNSEEN_SIZE.1 as u16,
            scrollback_lines: self.config.terminal.scrollback_lines,
            colors: self.terminal_colors(),
        };
        let shell = self
            .config
            .terminal
            .shell
            .clone()
            .unwrap_or_else(super::terminal_windows::default_shell);
        self.open_page(key, &options, |screen| {
            screen.run(&SpawnOptions {
                shell,
                command: None,
                cwd: directory.clone(),
                screen: options.clone(),
                for_agent: false,
            })
        })?;
        self.agent_run_started(
            key.clone(),
            "your shell",
            directory,
            /*yours*/ true,
            now,
        );
        Ok(())
    }

    /// The terminal of a command, in the preview or in a window.
    fn agent_run_session(&mut self, key: &CommandKey) -> Option<&mut TerminalSession> {
        match self.terminals.agent_pane(key) {
            Some(pane) => Some(pane.session_mut()),
            None => self.agent_watch.owned_session(key),
        }
    }

    pub(super) fn stop_agent_run(&mut self, key: &CommandKey) {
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
        self.service_shared_terminals_at(now);
        let keys: Vec<_> = self
            .agent_terminals
            .runs
            .iter()
            .filter(|run| run.end.is_none() || !run.waiters.is_empty())
            .map(|run| run.key.clone())
            .collect();
        self.release_agent_terminals();
        for key in keys {
            // Red runs some commands itself, so they do not end with the conversation.
            let session = SessionId::from_raw(key.session.clone());
            if !self.agent_manager.agents_mut().is_connected(&session)
                && !self.agent_terminals.is_yours(&key)
            {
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
        self.look_for_address(key, last_output, now);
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

    /// Lets go of terminals whose conversation is over. Windows keep what they show.
    fn release_agent_terminals(&mut self) {
        let mut over = Vec::new();
        for run in &self.agent_terminals.runs {
            let session = SessionId::from_raw(run.key.session.clone());
            let is_done = run.end.is_some() && run.waiters.is_empty() || run.yours;
            if is_done && !self.agent_manager.agents_mut().is_connected(&session) {
                over.push(run.key.clone());
            }
        }
        for key in over {
            self.release_agent_terminal(&key);
        }
    }

    fn release_agent_terminal(&mut self, key: &CommandKey) {
        let is_yours = self.agent_terminals.is_yours(key);
        self.agent_terminals.runs.retain(|run| run.key != *key);
        self.agent_watch.release(key);
        if let Some(pane) = self.terminals.agent_pane(key).filter(|_| is_yours) {
            // What the user runs there is theirs, like any terminal they opened.
            pane.disown();
            let id = pane.buffer_id();
            self.terminals.give_handle(id);
            self.name_terminal(id);
        }
    }

    /// Looks for the address of a server once it stops printing.
    fn look_for_address(&mut self, key: &CommandKey, last_output: Instant, now: Instant) {
        let Some(run) = self.agent_terminals.run_mut(key) else {
            return;
        };
        let is_quiet = now.saturating_duration_since(last_output) >= ADDRESS_AFTER;
        if run.yours || run.address.is_some() || run.looked == Some(last_output) || !is_quiet {
            return;
        }
        run.looked = Some(last_output);
        let output = self
            .agent_run_session(key)
            .and_then(|session| session.output().ok());
        let address = output.as_deref().and_then(local_address);
        if let Some(run) = self.agent_terminals.run_mut(key) {
            run.address = address;
        }
    }

    fn end_agent_run(&mut self, key: &CommandKey, code: Option<u32>, now: Instant) {
        let output = self
            .agent_run_session(key)
            .and_then(|session| session.output().ok())
            .unwrap_or_default();
        let Some(run) = self.agent_terminals.run_mut(key) else {
            return;
        };
        let code = code.filter(|_| !run.stopping && !run.yours);
        // Only what a result can show is worth keeping.
        let (output, _) = clip(&output, tools::MAX_READ_LINES, HEAD_LINES);
        let elapsed = now.saturating_duration_since(run.started);
        run.end = Some(Ended {
            code,
            at: now,
            elapsed,
            output,
        });
        let line = run.line.clone();
        if let Some(session) = self.agent_run_session(key) {
            let end = chapter_end(&line, code, elapsed, session.size().0);
            if let Err(error) = session.close_chapter(&end) {
                log!("could not close an agent command: {error}");
            }
            session.return_control();
        }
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
        let is_settled = run.end.is_some() || run.yours || run.is_asking() || changed_hands;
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
        let live = self.agent_run_session(key).map(|session| session.output());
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
                let text = live.and_then(Result::ok).unwrap_or_default();
                let elapsed = now.saturating_duration_since(run.started);
                ("running", text, elapsed)
            }
        };
        let (output, truncated) = clip(&text, lines, if first { HEAD_LINES } else { 0 });
        let mut report = json!({
            "ok": true,
            "terminal": key.id,
            "status": status,
            "elapsed_ms": elapsed.as_millis() as u64,
            "output": output,
            "output_truncated": truncated,
        });
        if let Some(code) = run.end.as_ref().and_then(|end| end.code) {
            report["exit_code"] = json!(code);
        }
        if run.yours && run.end.is_none() {
            report["user_has_control"] = json!(true);
            report["note"] = json!("The user opened a shell of their own here and may still be working in it. Run commands in another terminal.");
            if let Some((line, end)) = &run.before {
                report["previous_command"] = json!({
                    "command": line,
                    "exit_code": end.code,
                    "output": clip(&end.output, lines, HEAD_LINES).0,
                });
            }
        } else if controlled {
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
            .filter(|run| run.key.session == session && !run.yours)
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
            .filter(|run| !run.yours)
            .map(|run| run.key.clone())
            .filter(|key| session.is_none_or(|session| key.session == session))
            .collect();
        for key in &keys {
            self.stop_agent_run(key);
        }
    }

    pub(super) fn forget_agent_runs(&mut self) {
        self.stop_agent_runs(None);
        let runs = &self.agent_terminals.runs;
        for key in runs.iter().map(|run| run.key.clone()).collect::<Vec<_>>() {
            self.release_agent_terminal(&key);
        }
    }
}

#[cfg(all(test, unix, feature = "terminal"))]
#[path = "agent_terminals_tests.rs"]
pub(super) mod tests;
