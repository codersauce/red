//! Tools that run the agent's commands in a terminal the user can watch.
//!
//! Only a provider that can apply its own rules to a command offers them, so they are
//! kept apart from the tools every provider gets.

use std::{ffi::OsStr, path::Path, time::Duration};

use serde_json::{json, Value};

/// How long a command may keep the agent waiting before it goes on in the background.
pub(crate) const RUN_WAIT: Duration = Duration::from_secs(30);
pub(crate) const MAX_WAIT: Duration = Duration::from_secs(300);
/// Lines `read_terminal` returns unless asked for more.
pub(crate) const READ_LINES: usize = 200;
pub(crate) const MAX_READ_LINES: usize = 2000;
const MAX_COMMAND_BYTES: usize = 16 * 1024;

pub(crate) fn is_tool(name: &str) -> bool {
    matches!(name, "run_in_terminal" | "read_terminal" | "stop_terminal")
}

pub(crate) fn wait(seconds: Option<u64>, default: Duration) -> Duration {
    seconds.map_or(default, Duration::from_secs).min(MAX_WAIT)
}

/// Refuses what an approval dialog could not show for what it is.
pub(crate) fn check_command(command: &str) -> anyhow::Result<()> {
    anyhow::ensure!(!command.trim().is_empty(), "the command is empty");
    anyhow::ensure!(
        command.len() <= MAX_COMMAND_BYTES,
        "the command is too long; put it in a script file instead"
    );
    anyhow::ensure!(
        !command.chars().any(|c| {
            (c.is_control() && !matches!(c, '\n' | '\t'))
                || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        }),
        "the command has control or text-direction characters"
    );
    Ok(())
}

/// Where a command runs, for the user. The directory comes from the agent, so it is quoted.
pub(crate) fn place(directory: Option<&str>) -> String {
    match directory {
        None | Some("." | "") => "in the project folder".to_string(),
        Some(directory) => format!("in {directory:?}"),
    }
}

/// The result of a command the user did not allow.
pub(crate) fn declined() -> Value {
    json!({
        "ok": false,
        "declined": true,
        "error": "The user declined this command. Do not retry it or run it another way."
    })
}

/// The shell for the agent's commands: the user's, if agents know its syntax.
pub(crate) fn shell() -> String {
    let own = std::env::var("SHELL").ok().filter(|shell| {
        let name = Path::new(shell).file_name().and_then(OsStr::to_str);
        matches!(name, Some("zsh" | "bash" | "sh")) && Path::new(shell).is_file()
    });
    own.unwrap_or_else(|| {
        let common: &[&str] = if cfg!(target_os = "macos") {
            &["/bin/zsh", "/bin/bash"]
        } else {
            &["/bin/bash", "/usr/bin/bash"]
        };
        let found = common.iter().find(|shell| Path::new(shell).is_file());
        found.copied().unwrap_or("/bin/sh").to_string()
    })
}

pub(crate) fn definitions() -> Vec<Value> {
    let wait = |default: u64| json!({"type": "integer", "minimum": 0, "maximum": MAX_WAIT.as_secs(), "default": default});
    let tools = [
        (
            "run_in_terminal",
            "Run a shell command in a terminal the user watches live in Red. Use it for builds, tests, linters, scripts and dev servers. It runs on files as saved on disk. If the command is still going after wait_seconds, the result has status running and a terminal_id, and the command keeps going: use read_terminal to follow it and stop_terminal to end it. Leave a server running only when the user needs it. You cannot type into a program; waiting_for_input means it asks something only the user can answer, so prefer flags that avoid questions. A non-zero exit_code is a result, not a tool failure. unsaved_files lists open files whose latest text the command could not see.",
            json!({
                "command": {"type": "string", "minLength": 1, "description": "One shell command line."},
                "directory": {"type": "string", "description": "Workspace directory to run in. Defaults to the workspace root."},
                "wait_seconds": wait(RUN_WAIT.as_secs())
            }),
            vec!["command"],
        ),
        (
            "read_terminal",
            "Read the end of the output of a command you started with run_in_terminal, as it looks on screen. With wait_seconds it returns when the command ends or the time is up, so wait instead of reading repeatedly.",
            json!({
                "terminal_id": {"type": "string"},
                "wait_seconds": wait(0),
                "lines": {"type": "integer", "minimum": 1, "maximum": MAX_READ_LINES, "default": READ_LINES}
            }),
            vec!["terminal_id"],
        ),
        (
            "stop_terminal",
            "Stop a command you started with run_in_terminal and return the end of its output.",
            json!({"terminal_id": {"type": "string"}}),
            vec!["terminal_id"],
        ),
    ];
    tools
        .into_iter()
        .map(|(name, description, properties, required)| {
            json!({
                "type": "function",
                "name": name,
                "description": description,
                "inputSchema": {
                    "type": "object",
                    "properties": properties,
                    "required": required,
                    "additionalProperties": false
                }
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_tools::EditorToolCall;

    #[test]
    fn every_definition_parses_as_a_call_and_nothing_else_does() {
        for tool in definitions() {
            let name = tool["name"].as_str().unwrap();
            assert!(is_tool(name));
            let mut arguments = json!({});
            for required in tool["inputSchema"]["required"].as_array().unwrap() {
                arguments[required.as_str().unwrap()] = json!("x");
            }
            EditorToolCall::parse(name, arguments.clone()).unwrap();
            arguments["sandbox"] = json!("off");
            assert!(EditorToolCall::parse(name, arguments).is_err());
        }
    }

    #[test]
    fn commands_that_hide_what_they_do_are_refused() {
        check_command("cargo test \\\n\t--all").unwrap();
        for command in ["", " \n", "echo \u{1b}[2K", "echo \u{202e}fr", "a\rb"] {
            assert!(check_command(command).is_err(), "{command:?}");
        }
        assert!(check_command(&"x".repeat(MAX_COMMAND_BYTES + 1)).is_err());
    }
}
