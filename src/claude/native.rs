//! Bash belongs to the CLI. Red answers only an exact, live offer once.
use crate::{
    agent_backend::{
        ids::TurnId,
        types::{ToolActivity, ToolKind, ToolStatus},
    },
    agent_tools::{
        dispatch::dispatch_turn_tool, presentation::label, EditorToolCall, EditorToolHost,
        USER_DECISION_TOOL_TIMEOUT,
    },
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use tokio::{sync::Mutex, task::JoinSet, time::timeout};

#[derive(Default)]
pub(super) struct Bash {
    commands: HashMap<String, ToolActivity>,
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

impl Bash {
    pub fn start(&mut self, id: &str, input: &Value) -> Option<ToolActivity> {
        let command = input["command"].as_str()?;
        if id.is_empty() || command.trim().is_empty() {
            return None;
        }
        let title = format!("$ {}", label(command, 1024));
        let tool = ToolActivity {
            tool_call_id: id.into(),
            title: label(&title, 72),
            full_title: title,
            status: ToolStatus::InProgress,
            kind: ToolKind::Tool,
            detail: String::new(),
        };
        self.commands.insert(id.into(), tool.clone());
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
            || !self.commands.contains_key(tool)
            || offer["name"] != "Bash"
            || request["tool_name"] != "Bash"
            || offer["input"] != *input
            || !request["agent_id"].is_null()
            || input.as_object()?.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "command" | "description" | "timeout" | "run_in_background"
                )
            })
            || input.get("description").is_some_and(|v| !v.is_string())
            || input.get("timeout").is_some_and(|v| v.as_u64().is_none())
            || input.get("run_in_background").is_some_and(|v| v != false)
            || self.answers.len() >= 32
            || !self.requests.insert(id.into())
        {
            return None;
        }
        let command = input["command"].as_str()?;
        let message = format!("Allow Claude Code to run this command once? It can change files outside Red undo.\nCommand {command:?}\nWorkspace {cwd:?}");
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
        self.answers.spawn(async move {
            let result = timeout(
                USER_DECISION_TOOL_TIMEOUT,
                dispatch_turn_tool(
                    &Mutex::new(host),
                    &cancelled,
                    &session,
                    Some(turn),
                    EditorToolCall::ApproveNative { message },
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
            if let Some(tool) = self.commands.get_mut(&question.tool) {
                tool.status = ToolStatus::Cancelled;
            }
            json!({"behavior":"deny","message":"Command declined"})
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
        let mut tool = self.commands.remove(id)?;
        self.pending.retain(|_, q| q.tool != id);
        tool.status = if interrupted || matches!(tool.status, ToolStatus::Cancelled) {
            ToolStatus::Cancelled
        } else if block["is_error"] == true {
            ToolStatus::Failed
        } else {
            ToolStatus::Completed
        };
        let content = &block["content"];
        let output = content
            .as_str()
            .or_else(|| content[0]["text"].as_str())
            .unwrap_or_default();
        tool.detail = label(output, 2048);
        Some(tool)
    }

    pub fn unfinished(&mut self) -> impl Iterator<Item = ToolActivity> + '_ {
        self.stop();
        self.commands.drain().map(|(_, mut tool)| {
            tool.status = ToolStatus::Cancelled;
            tool
        })
    }
}
