//! Commands the agent runs in Red's terminals, through Codex's `command/exec`.
//!
//! That request applies the thread's sandbox but neither its approval setting nor the
//! user's command rules, so Red applies those first. It never allows more than Codex
//! would: a doubt becomes a question, or a refusal where Codex may not ask. The agent's
//! own shell stays available for whatever Red refuses.

use super::*;
use crate::{
    agent_backend::types::TerminalCommand,
    agent_tools::{
        shell_line::{self, Reading},
        terminal as tools,
    },
    embedded_terminal::{ExitStatus, ProcessControl, ProcessOutput},
};
use base64::{engine::general_purpose::STANDARD, Engine as _};

/// For one command of a line.
const COMMAND_CHECK_TIMEOUT: Duration = Duration::from_secs(10);
/// For all of them, so that a hanging Codex does not hold up a long line for minutes.
const LINE_CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const OWN_SHELL: &str =
    "Run it with your own shell instead, which applies Codex's approval settings.";

/// What it takes to evaluate the user's rules with the Codex in use.
#[derive(Debug, Clone)]
pub(super) struct RuleChecker {
    command: PathBuf,
    environment: HashMap<OsString, OsString>,
    /// Codex anchors the sandbox here, whatever directory a command starts in.
    root: PathBuf,
    command_timeout: Duration,
    line_timeout: Duration,
}

impl RuleChecker {
    /// `None` where Codex cannot stream a terminal or Red cannot draw one.
    pub(super) fn new(spec: &CodexProcessSpec) -> Option<Self> {
        (spec.policy.native_execution
            && crate::embedded_terminal::AVAILABLE
            // Its sandbox there does not support terminals.
            && !cfg!(windows))
        .then(|| Self {
            command: spec.command.clone(),
            environment: spec.environment.clone(),
            root: spec.current_dir.clone(),
            command_timeout: COMMAND_CHECK_TIMEOUT,
            line_timeout: LINE_CHECK_TIMEOUT,
        })
    }

    /// Every rules file that could apply. Codex skips some of them, such as those of a
    /// project it does not trust, so this can only be stricter.
    fn files(&self) -> std::io::Result<Vec<PathBuf>> {
        let codex_home = self
            .environment
            .get(OsStr::new("CODEX_HOME"))
            .cloned()
            .or_else(|| std::env::var_os("CODEX_HOME"))
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
            .or_else(|| Some(std::env::home_dir()?.join(".codex")));
        let projects = self.root.ancestors().map(|folder| folder.join(".codex"));
        let mut files = Vec::new();
        for folder in projects
            .chain(codex_home)
            .chain([PathBuf::from("/etc/codex")])
        {
            let entries = match std::fs::read_dir(folder.join("rules")) {
                Ok(entries) => entries,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) =>
                {
                    continue
                }
                Err(error) => return Err(error),
            };
            for entry in entries {
                let path = entry?.path();
                if path.extension() == Some(OsStr::new("rules")) && path.is_file() {
                    files.push(path);
                }
            }
        }
        files.sort_unstable();
        files.dedup();
        Ok(files)
    }

    /// The strictest answer for any command of the line. One that cannot be checked is a
    /// doubt about that command, and never hides what the rules say about another.
    async fn check(&self, script: &str) -> Verdict {
        let doubt = |error: anyhow::Error| {
            crate::log!("Could not check Codex's command rules: {error:#}");
            Verdict::Unknown
        };
        let files = match self.files() {
            Ok(files) => files,
            Err(error) => return doubt(error.into()),
        };
        if files.is_empty() {
            return Verdict::Clear;
        }
        let mut verdict = Verdict::Clear;
        let commands = plain_commands(script).unwrap_or_else(|| {
            verdict = hidden(&files);
            vec![shell_command(script)]
        });
        let end = Instant::now() + self.line_timeout;
        for command in commands {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                let error = anyhow::anyhow!("no time was left for the rest of the line");
                verdict = verdict.max(doubt(error));
                break;
            }
            let check = self.check_command(&files, command);
            let answer = timeout(left.min(self.command_timeout), check)
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("the check took too long")));
            verdict = verdict.max(answer.unwrap_or_else(doubt));
            if verdict == Verdict::Forbidden {
                break;
            }
        }
        verdict
    }

    /// Checks a line for a terminal of the user's, too, whose shell can read it differently.
    async fn check_reading(&self, script: &str, reading: &Reading) -> Verdict {
        let mut verdict = self.check(script).await;
        if reading.line != script && verdict != Verdict::Forbidden {
            verdict = verdict.max(self.check(&reading.line).await);
        }
        if !reading.is_sure {
            let hidden = self
                .files()
                .map_or(Verdict::Unknown, |files| hidden(&files));
            verdict = verdict.max(hidden);
        }
        verdict
    }

    async fn check_command(&self, files: &[PathBuf], command: Vec<String>) -> Result<Verdict> {
        let mut check = Command::new(&self.command);
        check.args(["execpolicy", "check", "--resolve-host-executables"]);
        for file in files {
            check.arg("--rules").arg(file);
        }
        let output = check
            .arg("--")
            .args(command)
            .envs(&self.environment)
            .current_dir(&self.root)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await?;
        anyhow::ensure!(output.status.success(), "it failed with {}", output.status);
        let answer: Value = serde_json::from_slice(&output.stdout)?;
        Ok(match answer.get("decision").map(Value::as_str) {
            None | Some(Some("allow")) => Verdict::Clear,
            Some(Some("prompt")) => Verdict::Prompt,
            Some(Some("forbidden")) => Verdict::Forbidden,
            Some(_) => Verdict::Unknown,
        })
    }
}

/// Rules match the words of a command, which a real shell script can hide.
fn hidden(files: &[PathBuf]) -> Verdict {
    let blocks = |path: &PathBuf| {
        std::fs::read_to_string(path).map_or(true, |text| {
            text.contains("prompt") || text.contains("forbid")
        })
    };
    if files.iter().any(blocks) {
        Verdict::Unknown
    } else {
        Verdict::Clear
    }
}

/// What the user's rules say, mildest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Verdict {
    Clear,
    /// Red could not tell.
    Unknown,
    Prompt,
    Forbidden,
}

#[derive(Debug, PartialEq, Eq)]
enum Decision {
    Run,
    /// With the reason to give the user.
    Ask(&'static str),
    /// With the reason to give the agent.
    Refuse(String),
}

/// The settings Codex reports for a thread.
#[derive(Debug, Clone, PartialEq)]
struct Settings {
    approval: Value,
    sandbox: Value,
    /// A profile of the user's own, which `sandbox` only approximates.
    custom_profile: bool,
}

impl Settings {
    fn is_unconfined(&self) -> bool {
        self.sandbox["type"] == "dangerFullAccess"
    }

    /// `reading` is there for a terminal of the user's.
    fn decide(&self, script: &str, reading: Option<&Reading>, verdict: Verdict) -> Decision {
        let refuse = |reason: &str| Decision::Refuse(format!("{reason} {OWN_SHELL}"));
        if verdict == Verdict::Forbidden {
            return Decision::Refuse(
                "One of the user's Codex rules forbids this command. Do not run it another way."
                    .to_string(),
            );
        }
        if self.custom_profile || !self.sandbox["type"].is_string() {
            return refuse("Red cannot apply this conversation's permission profile.");
        }
        let approval = self.approval.as_str();
        let may_ask = !(approval == Some("never") && self.is_unconfined());
        let reason = if verdict == Verdict::Prompt {
            "One of your Codex rules asks before this command."
        } else if verdict == Verdict::Unknown {
            "Red could not check it against your Codex rules."
        } else if approval == Some("untrusted") {
            "Codex is set to ask before commands."
        } else if may_ask && reading.is_some_and(|it| !it.is_sure) {
            "Red could not tell how your shell reads this line."
        } else if may_ask
            && (tools::looks_destructive(script)
                || reading.is_some_and(|it| tools::looks_destructive(&it.line)))
        {
            "It can delete files or run as another user."
        } else {
            return match approval {
                Some("never" | "on-request" | "on-failure") => Decision::Run,
                _ if self.approval["granular"].is_object() => Decision::Run,
                _ => refuse("Red does not know this conversation's approval setting."),
            };
        };
        match approval {
            Some("on-request" | "on-failure" | "untrusted") => Decision::Ask(reason),
            Some("never") => refuse("It needs an approval, and Codex is set to never ask."),
            // Parts of a granular setting reject what others would ask.
            _ => refuse("It needs an approval that Red cannot give here."),
        }
    }
}

/// Words of sh, bash, zsh and fish that another command can follow.
const KEYWORDS: [&str; 27] = [
    "if",
    "then",
    "elif",
    "else",
    "fi",
    "for",
    "foreach",
    "while",
    "until",
    "do",
    "done",
    "case",
    "esac",
    "select",
    "repeat",
    "function",
    "time",
    "coproc",
    "nocorrect",
    "noglob",
    "begin",
    "end",
    "switch",
    "and",
    "or",
    "not",
    "in",
];

/// The commands of a line made only of plain words and `&&`, `||`, `;` or `|`.
/// `None` when it takes a shell to tell what runs.
fn plain_commands(script: &str) -> Option<Vec<Vec<String>>> {
    let mut parts = vec![String::new()];
    let mut quote = None;
    let mut characters = script.trim().chars().peekable();
    while let Some(c) = characters.next() {
        match quote {
            Some(open) => {
                if c == open {
                    quote = None;
                } else if open == '"' && matches!(c, '$' | '`' | '\\' | '!') {
                    return None;
                }
            }
            None => match c {
                '\'' | '"' => quote = Some(c),
                ';' => {
                    parts.push(String::new());
                    continue;
                }
                '|' | '&' => {
                    let doubled = characters.next_if_eq(&c).is_some();
                    if (c == '&' && !doubled) || characters.peek() == Some(&'&') {
                        return None;
                    }
                    parts.push(String::new());
                    continue;
                }
                '$' | '`' | '\\' | '(' | ')' | '{' | '}' | '<' | '>' | '*' | '?' | '[' | ']'
                | '~' | '#' | '!' | '\n' => return None,
                _ => {}
            },
        }
        parts.last_mut()?.push(c);
    }
    if quote.is_some() {
        return None;
    }
    parts
        .iter()
        .map(|part| {
            // Neither a leading assignment nor a word such as `then` is the command.
            shlex::split(part).filter(|words| {
                words
                    .first()
                    .is_some_and(|word| !word.contains('=') && !KEYWORDS.contains(&word.as_str()))
            })
        })
        .collect()
}

fn shell_command(script: &str) -> Vec<String> {
    vec![tools::shell(), "-lc".to_string(), script.to_string()]
}

/// The terminals of one conversation.
#[derive(Debug)]
pub(super) struct Terminals {
    rules: Arc<RuleChecker>,
    settings: Settings,
    running: HashMap<String, ProcessOutput>,
}

impl Terminals {
    /// `thread` is the response that started the conversation.
    pub(super) fn new(rules: &Arc<RuleChecker>, thread: &Value) -> Self {
        Self {
            rules: Arc::clone(rules),
            settings: settings(thread, &thread["sandbox"]),
            running: HashMap::new(),
        }
    }

    pub(super) fn gate(&self) -> Gate {
        Gate {
            rules: Arc::clone(&self.rules),
            settings: self.settings.clone(),
        }
    }
}

fn settings(from: &Value, sandbox: &Value) -> Settings {
    // Profiles that come with Codex start with a colon and match a sandbox policy.
    let profile = from.pointer("/activePermissionProfile/id");
    Settings {
        approval: from["approvalPolicy"].clone(),
        sandbox: sandbox.clone(),
        custom_profile: profile
            .is_some_and(|id| !id.as_str().is_some_and(|id| id.starts_with(':'))),
    }
}

/// Settings can change while a conversation runs.
pub(super) fn settings_updated(params: &Value, sessions: &mut HashMap<String, Session>) {
    let changed = &params["threadSettings"];
    let terminals = params["threadId"]
        .as_str()
        .and_then(|id| sessions.get_mut(id))
        .and_then(|session| session.terminals.as_mut());
    if let Some(terminals) = terminals.filter(|_| changed.is_object()) {
        terminals.settings = settings(changed, &changed["sandboxPolicy"]);
    }
}

/// Decides about one command, away from the protocol loop.
pub(super) struct Gate {
    rules: Arc<RuleChecker>,
    settings: Settings,
}

impl Gate {
    pub(super) async fn call<H: CodexToolHost>(
        self,
        context: ToolContext<'_>,
        host: &Mutex<H>,
        tool: &str,
        arguments: Value,
    ) -> Result<Value> {
        let mut call = EditorToolCall::parse(tool, arguments)?;
        let dispatch = |call| {
            dispatch_turn_tool(
                host,
                &context.cancelled,
                context.session_id,
                context.turn,
                call,
            )
        };
        if let EditorToolCall::RunInTerminal {
            command,
            terminal,
            directory,
            read_for,
            ..
        } = &mut call
        {
            tools::check_command(command)?;
            anyhow::ensure!(
                context.cwd == self.rules.root,
                "This conversation has another workspace root. {OWN_SHELL}"
            );
            let own = terminal
                .as_deref()
                .filter(|name| name.starts_with(tools::OWN));
            let mut reading = None;
            if let Some(name) = own {
                // Before the user is asked about a line that then can't run.
                tools::check_typed_command(command.trim())?;
                let list = dispatch(EditorToolCall::ListTerminals {}).await?;
                let own = tools::own_terminal(&list, name).unwrap_or(&Value::Null);
                *read_for = own["shell"].as_str().map(str::to_string);
                reading = Some(shell_line::read(read_for.as_deref(), command));
            }
            let verdict = match &reading {
                Some(reading) => self.rules.check_reading(command, reading).await,
                None => self.rules.check(command).await,
            };
            match self.settings.decide(command, reading.as_ref(), verdict) {
                Decision::Run => {}
                Decision::Refuse(reason) => anyhow::bail!(reason),
                Decision::Ask(reason) => {
                    let sandbox = if own.is_some() || self.settings.is_unconfined() {
                        "without a sandbox"
                    } else {
                        "in Codex's sandbox"
                    };
                    let place = match own {
                        Some(name) => format!("in your terminal {name:?}"),
                        None => tools::place(directory.as_deref()),
                    };
                    let message = format!(
                        "Let Codex run this once in a terminal you can watch?\n{reason} It runs {place}, {sandbox}."
                    );
                    let answer = dispatch(EditorToolCall::ApproveNative {
                        message,
                        command: Some(command.clone()),
                        lasting: false,
                    })
                    .await?;
                    if answer["approved"] != true {
                        return Ok(tools::declined());
                    }
                }
            }
        }
        dispatch(call).await
    }
}

/// Starts a command the editor has a screen for.
#[allow(clippy::too_many_arguments)]
pub(super) async fn start(
    session_id: String,
    process_id: String,
    command: TerminalCommand,
    process: ProcessOutput,
    input: &mut (impl AsyncWrite + Unpin),
    pending: &mut HashMap<String, Pending>,
    sessions: &mut HashMap<String, Session>,
    next_id: &mut u64,
) -> Result<()> {
    let terminals = sessions
        .get_mut(&session_id)
        .and_then(|session| session.terminals.as_mut());
    // Dropping `process` tells the editor that nothing runs.
    let Some(terminals) = terminals else {
        return Ok(());
    };
    let id = rpc_id(next_id);
    let mut environment = HashMap::from(crate::embedded_terminal::PAGERS);
    environment.insert("COLORTERM", "truecolor");
    let request = json!({
        "id": id,
        "method": "command/exec",
        "params": {
            "command": shell_command(&command.command),
            "processId": process_id,
            "cwd": command.directory,
            "tty": true,
            "size": {"cols": command.cols, "rows": command.rows},
            "env": environment,
            "disableTimeout": true,
            // The default cap stops the stream without ending the command.
            "disableOutputCap": true,
            "sandboxPolicy": terminals.settings.sandbox
        }
    });
    terminals.running.insert(process_id.clone(), process);
    pending.insert(
        id,
        Pending::Terminal {
            session_id,
            process_id,
        },
    );
    write_message(input, &request).await
}

pub(super) async fn control(
    process_id: String,
    control: ProcessControl,
    input: &mut (impl AsyncWrite + Unpin),
    sessions: &HashMap<String, Session>,
    next_id: &mut u64,
) -> Result<()> {
    let is_running = sessions
        .values()
        .filter_map(|session| session.terminals.as_ref())
        .any(|terminals| terminals.running.contains_key(&process_id));
    if !is_running {
        return Ok(());
    }
    let (method, params) = match control {
        ProcessControl::Input(bytes) => (
            "command/exec/write",
            json!({"processId": process_id, "deltaBase64": STANDARD.encode(bytes)}),
        ),
        ProcessControl::Resize { cols, rows } => (
            "command/exec/resize",
            json!({"processId": process_id, "size": {"cols": cols, "rows": rows}}),
        ),
        ProcessControl::Stop => ("command/exec/terminate", json!({"processId": process_id})),
    };
    let id = rpc_id(next_id);
    write_message(
        input,
        &json!({"id": id, "method": method, "params": params}),
    )
    .await
}

/// Ends what a conversation left running before it is forgotten.
pub(super) async fn stop_all(
    session_id: &str,
    input: &mut (impl AsyncWrite + Unpin),
    sessions: &HashMap<String, Session>,
    next_id: &mut u64,
) -> Result<()> {
    let running: Vec<_> = sessions
        .get(session_id)
        .and_then(|session| session.terminals.as_ref())
        .map(|terminals| terminals.running.keys().cloned().collect())
        .unwrap_or_default();
    for process_id in running {
        control(process_id, ProcessControl::Stop, input, sessions, next_id).await?;
    }
    Ok(())
}

/// Hands output to the screen. Waiting here slows Codex down to what Red can draw.
pub(super) async fn output(params: &Value, sessions: &HashMap<String, Session>) {
    let process = params["processId"].as_str().and_then(|id| {
        sessions
            .values()
            .find_map(|session| session.terminals.as_ref()?.running.get(id))
    });
    let bytes = params["deltaBase64"]
        .as_str()
        .and_then(|delta| STANDARD.decode(delta).ok());
    if let (Some(process), Some(bytes)) = (process, bytes) {
        // The screen may already be gone, and the program is then being stopped.
        let _ = process.output.send(bytes).await;
    }
}

/// The response to `command/exec`, which arrives after all of its output.
pub(super) async fn ended(
    session_id: &str,
    process_id: &str,
    message: &Value,
    sessions: &mut HashMap<String, Session>,
) {
    let process = sessions
        .get_mut(session_id)
        .and_then(|session| session.terminals.as_mut())
        .and_then(|terminals| terminals.running.remove(process_id));
    let Some(process) = process else {
        return;
    };
    let code = if let Some(error) = message.get("error") {
        let reason = error["message"].as_str().unwrap_or("unknown error");
        let reason = crate::agent_tools::presentation::label(reason, 512);
        let text = format!("Codex could not run this command: {reason}\r\n");
        let _ = process.output.send(text.into_bytes()).await;
        // What shells use for a command that cannot be executed.
        126
    } else {
        let code = message.pointer("/result/exitCode").and_then(Value::as_i64);
        code.and_then(|code| u32::try_from(code).ok()).unwrap_or(1)
    };
    let _ = process.exit.send(ExitStatus { code });
}

#[cfg(all(test, unix))]
#[path = "terminal_tests.rs"]
mod tests;
