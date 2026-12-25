//! Native tools belong to the CLI. Red answers only an exact, live offer once.
use crate::{
    agent_backend::{
        ids::TurnId,
        types::{CommandEvent, CommandOutcome, ToolActivity, ToolKind, ToolStatus},
    },
    agent_tools::{
        dispatch::dispatch_turn_tool,
        presentation::{compact_path, label},
        EditorToolCall, EditorToolHost, USER_DECISION_TOOL_TIMEOUT,
    },
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use tokio::{sync::Mutex, task::JoinSet, time::timeout};

#[derive(Default)]
pub(super) struct NativeTools {
    activities: HashMap<String, ToolActivity>,
    /// Image files that are being read.
    pictures: HashMap<String, PathBuf>,
    pending: HashMap<String, Question>,
    requests: std::collections::HashSet<String>,
    pub answers: JoinSet<(String, bool)>,
}

struct Question {
    tool: String,
    input: Value,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Question {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl NativeTools {
    pub fn start(
        &mut self,
        id: &str,
        name: &str,
        input: &Value,
        cwd: &Path,
    ) -> Option<ToolActivity> {
        if id.is_empty() {
            return None;
        }
        let path_title = |path: &str| {
            let path = compact_path(path, cwd);
            let path = if path.is_empty() { "." } else { &path };
            format!("{name} {}", label(path, 52))
        };
        let (kind, title) = match name {
            "Bash" => {
                let command = input["command"].as_str().filter(|s| !s.trim().is_empty())?;
                (ToolKind::Tool, format!("$ {}", label(command, 1024)))
            }
            "Read" => (ToolKind::Read, path_title(input["file_path"].as_str()?)),
            "Edit" | "Write" => (ToolKind::Edit, path_title(input["file_path"].as_str()?)),
            "Grep" | "Glob" => (
                ToolKind::Search,
                path_title(input["path"].as_str().unwrap_or(".")),
            ),
            _ => return None,
        };
        let tool = ToolActivity {
            tool_call_id: id.into(),
            title: label(&title, 72),
            full_title: title,
            status: ToolStatus::InProgress,
            kind,
            detail: String::new(),
            picture: String::new(),
        };
        if name == "Read" {
            self.pictures
                .extend(super::content::picture_read(input).map(|path| (id.into(), path)));
        }
        self.activities.insert(id.into(), tool.clone());
        Some(tool)
    }

    pub fn ask(
        &mut self,
        frame: &Value,
        offer: &Value,
        cwd: &Path,
        host: EditorToolHost,
        session: String,
        turn: TurnId,
    ) -> Option<()> {
        let request = &frame["request"];
        let id = frame["request_id"].as_str()?;
        let tool = request["tool_use_id"].as_str()?;
        let input = &request["input"];
        if id.is_empty()
            || id.len() > 256
            || tool.is_empty()
            || offer["name"].as_str()?.is_empty()
            || offer["name"] != request["tool_name"]
            || offer["input"] != *input
            || !input.is_object()
            || self.answers.len() >= 32
            || !self.requests.insert(id.into())
        {
            return None;
        }
        let message = format!(
            "Allow Claude Code to use {} once?\n{}\nWorkspace {cwd:?}",
            request["tool_name"].as_str()?,
            input
        );
        if message.len() > 16 * 1024 {
            return None;
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        self.pending.insert(
            id.into(),
            Question {
                tool: tool.into(),
                input: input.clone(),
                cancelled: cancelled.clone(),
            },
        );
        let id = id.to_owned();
        let is_terminal = request["tool_name"]
            .as_str()
            .and_then(|name| name.strip_prefix("mcp__red__"))
            .is_some_and(crate::agent_tools::terminal::is_tool);
        if is_terminal {
            // Red asks about the command itself before it runs one.
            self.answers.spawn(async move { (id, true) });
            return Some(());
        }
        self.answers.spawn(async move {
            let result = timeout(
                USER_DECISION_TOOL_TIMEOUT,
                dispatch_turn_tool(
                    &Mutex::new(host),
                    &cancelled,
                    &session,
                    Some(turn),
                    EditorToolCall::ApproveNative {
                        message,
                        command: None,
                        lasting: false,
                    },
                ),
            )
            .await;
            (
                id,
                matches!(result, Ok(Ok(value)) if value["approved"] == true),
            )
        });
        Some(())
    }

    pub fn answer(&mut self, id: &str, approved: bool) -> Option<Value> {
        let question = self.pending.remove(id)?;
        let response = if approved && !question.cancelled.load(Ordering::Relaxed) {
            json!({"behavior":"allow","updatedInput":question.input})
        } else {
            if let Some(tool) = self.activities.get_mut(&question.tool) {
                tool.status = ToolStatus::Cancelled;
            }
            json!({"behavior":"deny","message":"Tool declined"})
        };
        Some(
            json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":response}}),
        )
    }

    pub fn cancel(&mut self, id: &str) {
        self.pending.remove(id);
    }

    pub fn stop(&mut self) {
        self.pending.clear();
        self.answers.abort_all();
    }

    pub fn finish(&mut self, block: &Value, interrupted: bool) -> Option<ToolActivity> {
        let id = block["tool_use_id"].as_str()?;
        let mut tool = self.activities.remove(id)?;
        self.pending.retain(|_, q| q.tool != id);
        tool.status = if interrupted || matches!(tool.status, ToolStatus::Cancelled) {
            ToolStatus::Cancelled
        } else if block["is_error"] == true {
            ToolStatus::Failed
        } else {
            ToolStatus::Completed
        };
        let picture = self.pictures.remove(id);
        if let (Some(path), ToolStatus::Completed) = (picture, tool.status) {
            tool.picture = crate::agent_images::markdown(&path);
        }
        // Only Bash has an output preview. Even file-tool errors may quote source.
        if matches!(tool.kind, ToolKind::Tool) {
            let content = &block["content"];
            let output = content
                .as_str()
                .or_else(|| content[0]["text"].as_str())
                .unwrap_or_default();
            tool.detail = label(output, 2048);
        }
        Some(tool)
    }

    /// Claude reports output only at the end, with the exit code as a first line.
    pub fn command_finished(tool: &ToolActivity, block: &Value) -> Option<CommandEvent> {
        if !matches!(tool.kind, ToolKind::Tool) {
            return None;
        }
        let content = &block["content"];
        let output = match content.as_array() {
            Some(parts) => parts
                .iter()
                .filter_map(|part| part["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            None => content.as_str().unwrap_or_default().to_string(),
        };
        let mut exit = None;
        let mut text = output.as_str();
        if matches!(tool.status, ToolStatus::Failed) {
            let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
            if let Some(code) = first
                .strip_prefix("Exit code ")
                .and_then(|code| code.trim().parse().ok())
            {
                (exit, text) = (Some(code), rest);
            }
        }
        Some(CommandEvent::Finished {
            id: tool.tool_call_id.clone(),
            output: Some(text.to_string()),
            outcome: match tool.status {
                ToolStatus::Completed => CommandOutcome::Passed,
                ToolStatus::Failed => CommandOutcome::Failed(exit),
                _ => CommandOutcome::Cancelled,
            },
            elapsed: None,
        })
    }

    pub fn unfinished(&mut self) -> impl Iterator<Item = ToolActivity> + '_ {
        self.stop();
        self.activities.drain().map(|(_, mut tool)| {
            tool.status = ToolStatus::Cancelled;
            tool
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_images::{absolute, markdown};

    #[test]
    fn a_picture_that_claude_reads_is_shown_once_it_is_read() {
        let mut tools = NativeTools::default();
        let mut read = |id: &str, file: &str, failed: bool| {
            let input = json!({"file_path":absolute(file)});
            let started = tools.start(id, "Read", &input, &absolute("/workspace"));
            assert_eq!(started.unwrap().picture, "");
            let result = json!({"tool_use_id":id,"content":"","is_error":failed});
            tools.finish(&result, false).unwrap().picture
        };
        let shown = markdown(&absolute("/workspace/shot.PNG"));
        assert_eq!(read("a", "/workspace/shot.PNG", false), shown);
        assert_eq!(read("b", "/workspace/shot.PNG", true), "");
        assert_eq!(read("c", "/workspace/main.rs", false), "");
        assert!(tools.pictures.is_empty());
    }

    #[test]
    fn a_finished_command_reports_its_whole_output_and_exit_code() {
        let mut tools = NativeTools::default();
        let cwd = Path::new("/workspace");
        for (error, content, interrupted, output, outcome) in [
            (false, json!("ok\n"), false, "ok\n", CommandOutcome::Passed),
            (
                true,
                json!([{"type":"text","text":"Exit code 2\nbad\nworse"}]),
                false,
                "bad\nworse",
                CommandOutcome::Failed(Some(2)),
            ),
            (
                true,
                json!("timed out"),
                false,
                "timed out",
                CommandOutcome::Failed(None),
            ),
            (true, json!(""), true, "", CommandOutcome::Cancelled),
        ] {
            tools
                .start("a", "Bash", &json!({"command":"make"}), cwd)
                .unwrap();
            let block = json!({"tool_use_id":"a","is_error":error,"content":content});
            let tool = tools.finish(&block, interrupted).unwrap();
            assert!(
                NativeTools::command_finished(&tool, &block)
                    == Some(CommandEvent::Finished {
                        id: "a".into(),
                        output: Some(output.into()),
                        outcome,
                        elapsed: None,
                    }),
                "{output}"
            );
        }
        tools
            .start("r", "Read", &json!({"file_path":"a.rs"}), cwd)
            .unwrap();
        let block = json!({"tool_use_id":"r","content":"private"});
        let tool = tools.finish(&block, false).unwrap();
        assert!(NativeTools::command_finished(&tool, &block).is_none());
    }

    #[test]
    fn native_file_activity_shows_only_paths_and_ignores_mcp() {
        let mut tools = NativeTools::default();
        let cwd = Path::new("/workspace");
        let input = json!({
            "file_path": "/workspace/src/lib.rs", "path": "/workspace/src",
            "content": "private", "new_string": "private", "pattern": "private"
        });
        for name in ["Read", "Edit", "Write", "Grep", "Glob"] {
            let row = tools.start(name, name, &input, cwd).unwrap();
            let path = if matches!(name, "Grep" | "Glob") {
                "src"
            } else {
                "src/lib.rs"
            };
            assert_eq!(row.full_title, format!("{name} {path}"));
            assert_eq!(row.title, row.full_title);
            assert_eq!(row.status, ToolStatus::InProgress);
            assert!(row.detail.is_empty());
        }
        assert!(tools
            .start("mcp", "mcp__red__read_file", &input, cwd)
            .is_none());
        for name in ["Glob", "Grep", "Write", "Edit", "Read"] {
            let result = json!({"tool_use_id":name,"content":"private","is_error":name == "Edit"});
            let row = tools.finish(&result, false).unwrap();
            assert_eq!(row.tool_call_id, name);
            assert!(row.detail.is_empty());
            let expected = if name == "Edit" {
                ToolStatus::Failed
            } else {
                ToolStatus::Completed
            };
            assert_eq!(row.status, expected);
        }
        assert!(tools.unfinished().next().is_none());
    }
}
