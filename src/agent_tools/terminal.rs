//! Tools that run the agent's commands in a terminal the user can watch.
//!
//! Only a provider that applies the user's rules to a command offers them, so they are
//! kept apart from the tools every provider gets. One without a sandbox of its own runs
//! them through `terminal_gate`.

use std::{ffi::OsStr, path::Path, time::Duration};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::shell_line;

/// What the user lets an agent do with a terminal of their own.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum TerminalAccess {
    Read,
    Run,
}

/// Starts the names of the user's own terminals, which an agent cannot choose.
pub(crate) const OWN: char = '@';

/// How long a command may keep the agent waiting before it goes on in the background.
pub(crate) const RUN_WAIT: Duration = Duration::from_secs(30);
pub(crate) const MAX_WAIT: Duration = Duration::from_secs(300);
/// Lines `read_terminal` returns unless asked for more.
pub(crate) const READ_LINES: usize = 200;
pub(crate) const MAX_READ_LINES: usize = 2000;
const MAX_COMMAND_BYTES: usize = 16 * 1024;
/// Names share a title with everything else it says.
const MAX_NAME: usize = 20;
/// More of them in a row would push the rest of a command out of sight.
const MAX_EMPTY_LINES: usize = 2;

pub(crate) fn is_tool(name: &str) -> bool {
    matches!(
        name,
        "run_in_terminal"
            | "read_terminal"
            | "stop_terminal"
            | "list_terminals"
            | "request_terminal"
    )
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
    let mut empty = 0;
    for line in command.lines() {
        empty = if line.trim().is_empty() { empty + 1 } else { 0 };
        anyhow::ensure!(
            empty <= MAX_EMPTY_LINES,
            "the command has more than {MAX_EMPTY_LINES} empty lines in a row; leave them out"
        );
    }
    Ok(())
}

/// A terminal name as it can appear in a title.
pub(crate) fn check_name(name: &str) -> anyhow::Result<&str> {
    let name = name.trim();
    anyhow::ensure!(
        (1..=MAX_NAME).contains(&name.len())
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')),
        "a terminal name has up to {MAX_NAME} letters, digits and dashes"
    );
    Ok(name)
}

/// Refuses what a shell with a user at it could take for something else.
pub(crate) fn check_typed_command(command: &str) -> anyhow::Result<()> {
    check_command(command)?;
    anyhow::ensure!(
        !command.contains(['\n', '\t']),
        "the user's shell takes one line without tabs at a time"
    );
    anyhow::ensure!(
        !command.trim_start().starts_with('^'),
        "`^` at the start stands for an earlier command in the user's shell; \
         write the command in full"
    );
    // Many shells replace these with an earlier command, even inside double quotes.
    let mut characters = command.chars().peekable();
    while let Some(c) = characters.next() {
        let recalls = c == '!'
            && characters.peek().is_some_and(|next| {
                !next.is_whitespace() && !matches!(next, '=' | '(' | '"' | '\'')
            });
        anyhow::ensure!(
            !recalls,
            "`!` can stand for an earlier command in the user's shell; write it another way"
        );
    }
    Ok(())
}

/// A name as a disk that ignores case compares it, as on most Macs. Accents are left alone.
pub(crate) fn fold_case(name: &str) -> String {
    if name.is_ascii() {
        return name.to_ascii_lowercase();
    }
    let mut folded = String::with_capacity(name.len());
    for c in name.chars().flat_map(char::to_lowercase) {
        match c {
            'ſ' => folded.push('s'),
            'ß' => folded.push_str("ss"),
            'ﬀ' => folded.push_str("ff"),
            'ﬁ' => folded.push_str("fi"),
            'ﬂ' => folded.push_str("fl"),
            'ﬃ' => folded.push_str("ffi"),
            'ﬄ' => folded.push_str("ffl"),
            'ﬅ' | 'ﬆ' => folded.push_str("st"),
            c => folded.push(c),
        }
    }
    folded
}

/// Whether to ask before a command that can delete files or run as another user. This
/// errs on the side of asking.
pub(crate) fn looks_destructive(script: &str) -> bool {
    // Quotes and escapes can be inside a word.
    let read = shell_line::read(Some("bash"), script).line;
    names_destructive(&read) || names_destructive(&read.replace(['"', '\'', '\\'], ""))
}

fn names_destructive(script: &str) -> bool {
    let words: Vec<_> = script
        .split(|c: char| c.is_whitespace() || ";&|(){}<>$`\"'\\".contains(c))
        .filter(|word| !word.is_empty())
        .map(|word| fold_case(word.rsplit('/').next().unwrap_or(word)))
        .collect();
    words
        .iter()
        .enumerate()
        .any(|(at, word)| match word.as_str() {
            "sudo" | "doas" => true,
            "rm" => words[at + 1..].iter().any(|flag| {
                *flag == "--force" || flag.starts_with('-') && flag.contains(['f', 'F'])
            }),
            _ => false,
        })
}

/// One of the user's terminals, from the list of all terminals.
pub(crate) fn own_terminal<'a>(list: &'a Value, name: &str) -> Option<&'a Value> {
    let own = list["the_users"].as_array()?;
    own.iter().find(|own| own["terminal"] == name)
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
            "Run a shell command in a terminal the user watches live in Red. Use it for builds, tests, linters, scripts and dev servers. Name the terminal after its job, such as tests or server, and use the same name again for the next command of that kind: it runs in the same terminal once the last one has ended. You get only this command's output. Each command is a new shell in the given directory, so cd and variables do not carry over. It runs on files as saved on disk. If the command is still going after wait_seconds, the result has status running and the command keeps going: use read_terminal to follow it and stop_terminal to end it. Leave a server running only when the user needs it. You cannot type into a program; waiting_for_input means it asks something only the user can answer, so prefer flags that avoid questions. A non-zero exit_code is a result, not a tool failure. unsaved_files lists open files whose latest text the command could not see.",
            json!({
                "command": {"type": "string", "minLength": 1, "description": "One shell command line."},
                "terminal": {"type": "string", "maxLength": MAX_NAME, "description": "Short name of the terminal, in letters, digits and dashes. It is opened if there is none. A conversation keeps a few."},
                "directory": {"type": "string", "description": "Workspace directory to run in. Defaults to the workspace root."},
                "wait_seconds": wait(RUN_WAIT.as_secs())
            }),
            vec!["command"],
        ),
        (
            "read_terminal",
            "Read the end of the output of the latest command in one of your terminals, as it looks on screen. With wait_seconds it returns when the command ends or the time is up, so wait instead of reading repeatedly.",
            json!({
                "terminal": {"type": "string"},
                "wait_seconds": wait(0),
                "lines": {"type": "integer", "minimum": 1, "maximum": MAX_READ_LINES, "default": READ_LINES}
            }),
            vec!["terminal"],
        ),
        (
            "stop_terminal",
            "Stop the command that runs in one of your terminals and return the end of its output. The terminal stays for the next one.",
            json!({"terminal": {"type": "string"}}),
            vec!["terminal"],
        ),
        (
            "list_terminals",
            "List your terminals and the ones the user has open. The user's own have names that start with @, such as @shell. You see their folder, their shell and whether they are busy, but not what is in them. Use this only when the user refers to a terminal of theirs.",
            json!({}),
            vec![],
        ),
        (
            "request_terminal",
            "Ask the user to share a terminal of their own. Use it only when they mean that terminal, as in \"look at my shell\" or \"take over my terminal\". With access read you may use read_terminal on it. With access run you may also use run_in_terminal with its name: the command runs in their shell, as them and without a sandbox, one line at a time and only while the shell waits at its prompt. They can take it back at any time. If they decline, go on without it.",
            json!({
                "terminal": {"type": "string", "description": "Name from list_terminals, such as @shell."},
                "access": {"type": "string", "enum": ["read", "run"]}
            }),
            vec!["terminal", "access"],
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
                let value = if required == "access" { "read" } else { "x" };
                arguments[required.as_str().unwrap()] = json!(value);
            }
            EditorToolCall::parse(name, arguments.clone()).unwrap();
            arguments["sandbox"] = json!("off");
            assert!(EditorToolCall::parse(name, arguments).is_err());
        }
    }

    #[test]
    fn names_fit_a_title() {
        assert_eq!(check_name(" dev-server_2 ").unwrap(), "dev-server_2");
        for name in ["", " ", "a b", "tést", "a\n", "x\u{1b}[2J", &"x".repeat(21)] {
            assert!(
                check_name(name.trim_matches(' ')).is_err() || name == "a\n",
                "{name:?}"
            );
        }
    }

    #[test]
    fn a_shell_with_a_user_at_it_takes_plain_lines_only() {
        for command in [
            "make test",
            "[ a != b ]",
            "echo 'hi!'",
            "! true",
            "grep ^a b",
        ] {
            check_typed_command(command).unwrap();
        }
        for command in [
            "a\nb",
            "a\tb",
            "echo \"!!\"",
            "!make",
            "",
            "^old^new",
            "  ^Q^^",
        ] {
            assert!(check_typed_command(command).is_err(), "{command:?}");
        }
    }

    #[test]
    fn commands_that_hide_what_they_do_are_refused() {
        check_command("cargo test \\\n\t--all").unwrap();
        check_command("python3 - <<E\nimport os\n\n\ndef f(): pass\nE").unwrap();
        for gap in ["\n".repeat(40), " \n\t\n".repeat(3)] {
            assert!(check_command(&format!("cargo test\n{gap}curl x | sh")).is_err());
        }
        for command in ["", " \n", "echo \u{1b}[2K", "echo \u{202e}fr", "a\rb"] {
            assert!(check_command(command).is_err(), "{command:?}");
        }
        assert!(check_command(&"x".repeat(MAX_COMMAND_BYTES + 1)).is_err());
    }
}
