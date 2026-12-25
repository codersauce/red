//! Commands Claude runs in Red's terminals.
//!
//! Claude Code cannot stream a terminal, so Red runs these itself, outside any sandbox.
//! Nothing starts before the user has agreed to that exact command in that directory.

use crate::agent_tools::{
    dispatch::{dispatch_turn_tool, ToolContext},
    terminal::{check_command, declined, looks_destructive, place, OWN},
    EditorToolCall, EditorToolHost,
};
use anyhow::Result;
use serde_json::Value;
use std::{
    collections::HashSet,
    sync::{Arc, Mutex as StdMutex},
};
use tokio::sync::Mutex;

pub(super) const AVAILABLE: bool = crate::embedded_terminal::AVAILABLE && !cfg!(windows);
pub(super) const GUIDANCE: &str = " Run builds, tests, linters, scripts and dev servers with run_in_terminal: the user watches it live. Name the terminal after its job and use it again. Red asks them once for each exact command line and directory, so repeat the same line instead of varying it, and use Bash for quick lookups. When the user refers to a terminal of their own, as in @shell or \"my shell\", use list_terminals and request_terminal.";
const DIRECTORIES_AND_COMMANDS: usize = 1024;

/// Commands the user agreed to in one conversation, with their directory.
#[derive(Clone, Default)]
pub(super) struct Approved(Arc<StdMutex<HashSet<(String, String)>>>);

impl Approved {
    fn contains(&self, entry: &(String, String)) -> bool {
        self.0.lock().is_ok_and(|approved| approved.contains(entry))
    }

    fn insert(&self, entry: (String, String)) {
        if let Ok(mut approved) = self.0.lock() {
            if approved.len() < DIRECTORIES_AND_COMMANDS {
                approved.insert(entry);
            }
        }
    }
}

pub(super) async fn call(
    context: ToolContext<'_>,
    host: &Mutex<EditorToolHost>,
    approved: &Approved,
    tool: &str,
    arguments: Value,
) -> Result<Value> {
    let call = EditorToolCall::parse(tool, arguments)?;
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
        terminal: Some(name),
        ..
    } = &call
    {
        // The user handed this shell over, which covers all but what can do harm.
        if name.starts_with(OWN) {
            check_command(command)?;
            if looks_destructive(command) {
                let question = EditorToolCall::ApproveNative {
                    message: format!(
                        "Let Claude Code run this once?\nIt can delete files or run as another user. It runs in your terminal {name:?}, without a sandbox."
                    ),
                    command: Some(command.clone()),
                    lasting: false,
                };
                if dispatch(question).await?["approved"] != true {
                    return Ok(declined());
                }
            }
            return dispatch(call).await;
        }
    }
    if let EditorToolCall::RunInTerminal {
        command, directory, ..
    } = &call
    {
        check_command(command)?;
        let directory = directory.as_deref().unwrap_or(".");
        let entry = (directory.to_string(), command.clone());
        if !approved.contains(&entry) {
            let message = format!(
                "Let Claude Code run this in a terminal you can watch?\nIt runs {}, without a sandbox. Red will not ask again for exactly this command in this conversation.",
                place(Some(directory))
            );
            let question = EditorToolCall::ApproveNative {
                message,
                command: Some(command.clone()),
                lasting: true,
            };
            if dispatch(question).await?["approved"] != true {
                return Ok(declined());
            }
            approved.insert(entry);
        }
    }
    dispatch(call).await
}
