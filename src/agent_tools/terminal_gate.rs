//! Commands that an agent without a sandbox of its own runs in Red's terminals.
//!
//! Such an agent cannot stream a terminal, so Red runs these itself. Nothing that the
//! user's rules deny starts at all. If the agent asks before a command, nothing starts
//! before the user has agreed to that exact command in that directory.

use super::{
    command_rules::{Rules, Verdict},
    dispatch::{dispatch_turn_tool, tool_definitions, ToolContext},
    shell_line,
    terminal::{
        check_command, check_typed_command, declined, definitions, looks_destructive, own_terminal,
        place, OWN,
    },
    EditorToolCall, EditorToolHost,
};
use anyhow::Result;
use serde_json::Value;
use std::{
    collections::HashSet,
    future::Future,
    path::PathBuf,
    sync::{Arc, Mutex as StdMutex},
};
use tokio::sync::Mutex;

pub(crate) const AVAILABLE: bool = crate::embedded_terminal::AVAILABLE && !cfg!(windows);
pub(crate) const GUIDANCE: &str = " Run builds, tests, linters, scripts and dev servers with run_in_terminal: the user watches it live. Name the terminal after its job and use it again. Red may ask them once for each exact command line and directory, so repeat the same line instead of varying it, and use Bash for quick lookups. When the user refers to a terminal of their own, as in @shell or \"my shell\", use list_terminals and request_terminal.";
const DIRECTORIES_AND_COMMANDS: usize = 1024;

/// What the user's settings for an agent say about its commands.
#[derive(Clone)]
pub(crate) struct CommandPolicy {
    /// The agent's name, for the user.
    pub agent: &'static str,
    pub rules: Arc<Rules>,
    /// Whether a command that no rule is about needs a yes.
    pub asks: bool,
}

/// Red's tools for an agent that runs its commands through [`call`].
pub(crate) fn tools() -> Vec<Value> {
    let mut tools = match tool_definitions() {
        Value::Array(tools) => tools,
        _ => Vec::new(),
    };
    if AVAILABLE {
        tools.extend(definitions());
    }
    tools
}

/// Commands the user agreed to in one conversation, with their directory, and whether Red
/// could not check them against the user's rules.
#[derive(Clone, Default)]
pub(crate) struct Approved(Arc<StdMutex<HashSet<Entry>>>);
type Entry = (String, String, bool);

impl Approved {
    fn contains(&self, entry: &Entry) -> bool {
        self.0.lock().is_ok_and(|approved| approved.contains(entry))
    }

    fn insert(&self, entry: Entry) {
        if let Ok(mut approved) = self.0.lock() {
            if approved.len() < DIRECTORIES_AND_COMMANDS {
                approved.insert(entry);
            }
        }
    }
}

/// The folder of one of the user's terminals.
fn folder_of(own: &Value) -> Option<PathBuf> {
    let folder = own["folder"].as_str()?;
    match folder.strip_prefix('~') {
        Some(rest) => Some(crate::utils::home_dir()?.join(rest.trim_start_matches('/'))),
        None => Some(PathBuf::from(folder)),
    }
}

/// Runs a terminal tool. Only a command needs the `policy`.
pub(crate) async fn call(
    context: ToolContext<'_>,
    host: &Mutex<EditorToolHost>,
    approved: &Approved,
    policy: impl Future<Output = CommandPolicy>,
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
    let EditorToolCall::RunInTerminal {
        command,
        directory,
        terminal,
        read_for,
        ..
    } = &mut call
    else {
        return dispatch(call).await;
    };
    check_command(command)?;
    let CommandPolicy { agent, rules, asks } = policy.await;
    let own = terminal.as_deref().filter(|name| name.starts_with(OWN));
    let mut folder = Some(context.cwd.join(directory.as_deref().unwrap_or(".")));
    let mut reading = None;
    if let Some(name) = own {
        // Before the user is asked about a line that then can't run.
        check_typed_command(command.trim())?;
        let list = dispatch(EditorToolCall::ListTerminals {}).await?;
        let own = own_terminal(&list, name).unwrap_or(&Value::Null);
        folder = folder_of(own);
        *read_for = own["shell"].as_str().map(str::to_string);
        reading = Some(shell_line::read(read_for.as_deref(), command));
    }
    let mut verdict = rules.check_in_time(command, folder.clone()).await;
    if let Some(reading) = reading.as_ref().filter(|it| it.line != *command) {
        verdict = verdict.max(rules.check_in_time(&reading.line, folder).await);
    }
    let mut reason = match &verdict {
        Verdict::Clear => String::new(),
        Verdict::Unknown => format!("Red could not check this against your {agent} rules. "),
        Verdict::Ask(rule) => format!("Your {agent} rule `{rule}` asks before this. "),
        Verdict::Deny(rule) => anyhow::bail!(
            "The user's {agent} rule `{rule}` denies this command. Do not run it another way."
        ),
    };
    let ask = |message, lasting| {
        dispatch(EditorToolCall::ApproveNative {
            message,
            command: Some(command.clone()),
            lasting,
        })
    };
    if let Some(name) = own {
        // The user handed this shell over, which covers all but what can do harm and what
        // their rules are about.
        let is_sure = reading.as_ref().is_some_and(|it| it.is_sure);
        if !is_sure {
            reason.push_str("Red could not tell how your shell reads this line. ");
        }
        if looks_destructive(command) || reading.is_some_and(|it| looks_destructive(&it.line)) {
            reason.push_str("It can delete files or run as another user. ");
        }
        if !reason.is_empty() {
            let message = format!(
                "Let {agent} run this once?\n{reason}It runs in your terminal {name:?}, without a sandbox."
            );
            if ask(message, false).await?["approved"] != true {
                return Ok(declined());
            }
        }
        return dispatch(call).await;
    }
    let directory = directory.as_deref().unwrap_or(".");
    let place = place(Some(directory));
    if matches!(verdict, Verdict::Ask(_)) {
        // Such a rule asks every time.
        let message = format!(
            "Let {agent} run this once in a terminal you can watch?\n{reason}It runs {place}, without a sandbox."
        );
        if ask(message, false).await?["approved"] != true {
            return Ok(declined());
        }
        return dispatch(call).await;
    }
    if !asks && verdict == Verdict::Clear {
        return dispatch(call).await;
    }
    // A yes to a command that the rules allowed doesn't cover a later doubt.
    let entry = (
        directory.to_string(),
        command.clone(),
        verdict == Verdict::Unknown,
    );
    if !approved.contains(&entry) {
        let message = format!(
            "Let {agent} run this in a terminal you can watch?\n{reason}It runs {place}, without a sandbox. Red will not ask again for exactly this command in this conversation."
        );
        if ask(message, true).await?["approved"] != true {
            return Ok(declined());
        }
        approved.insert(entry);
    }
    dispatch(call).await
}
