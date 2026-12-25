//! Native Codex execution uses the installed provider's sandbox and approvals.
//! Editor tools are still the only source of attributed buffer transactions.

use super::*;
use crate::agent_backend::types::{
    CommandEvent, CommandOutcome, ToolActivity, ToolKind, ToolStatus,
};
use crate::agent_tools::presentation::label;

const OUTPUT_LIMIT: usize = 2048;
const REVIEW_LIMIT: usize = 16 * 1024;
const ITEM_LIMIT: usize = 32;
const NATIVE_GUIDANCE: &str = "You are working with the user in Red. Always use Red's list_files, search_files, read_file, apply_edits and write_file for workspace discovery, source reads and edits when supported. This lets the user follow your work and undo edits. When run_in_terminal is available, use it for builds, tests, linters, scripts and servers, because the user watches those live; name the terminal after its job and use it again. When the user refers to a terminal of their own, as in @shell or \"my shell\", use list_terminals and request_terminal. Reserve native execution for quick lookups, commands that must leave the sandbox and anything else Red tools cannot perform. Red buffers include unsaved work. Read before writing and pass the exact numeric expected_revision from the result (0 for a missing file). In Code Mode, inspect the returned value and parse JSON text before accessing revision. Never retry a declined edit. A saved:false edit exists only in Red. Native commands and file tools see disk, can miss unsaved work, and do not participate in editor undo. Never overwrite user changes. Run relevant checks. Report what ran and distinguish disk results from unsaved buffers. Use Red's LSP and annotation tools for diagnostics and review. Use open_file, select_text and navigation only when the user asks to navigate.";

pub(super) fn inherit_policy(params: &mut Value) {
    let params = params.as_object_mut().expect("Red builds object params");
    for key in ["approvalPolicy", "sandboxPolicy", "sandbox", "environments"] {
        params.remove(key);
    }
    if params.remove("baseInstructions").is_some() {
        params.insert("developerInstructions".into(), json!(NATIVE_GUIDANCE));
    }
}

/// Dropping a question retires even an already visible confirmation.
#[derive(Debug)]
struct Question {
    token: Arc<AtomicBool>,
    item: String,
}

impl Drop for Question {
    fn drop(&mut self) {
        self.token.store(true, Ordering::Relaxed);
    }
}

#[derive(Debug, Default)]
pub(super) struct NativeTurn {
    commands: HashMap<String, ToolActivity>,
    patches: HashMap<String, String>,
    questions: HashMap<String, Question>,
}

impl NativeTurn {
    pub(super) fn resolved(&mut self, id: &Value) {
        self.questions.remove(&id.to_string());
    }

    pub(super) fn stop(&self) {
        for question in self.questions.values() {
            question.token.store(true, Ordering::Relaxed);
        }
    }

    fn set_patch(&mut self, id: &str, changes: &Value) {
        for question in self.questions.values().filter(|q| q.item == id) {
            question.token.store(true, Ordering::Relaxed);
        }
        self.patches.remove(id);
        let Some(changes) = changes.as_array().filter(|rows| !rows.is_empty()) else {
            return;
        };
        if self.patches.len() >= ITEM_LIMIT {
            return;
        }
        let mut patch = String::new();
        for change in changes {
            let (Some(path), Some(diff), Some(kind)) = (
                change["path"].as_str(),
                change["diff"].as_str(),
                change["kind"]["type"].as_str(),
            ) else {
                return;
            };
            if !matches!(kind, "update" | "delete" | "add") || diff.len() > REVIEW_LIMIT {
                return;
            }
            patch.push_str(&format!("{kind} {path:?}"));
            if let Some(to) = change["kind"]["move_path"].as_str() {
                patch.push_str(&format!(" → {to:?}"));
            }
            // Keep each line visible including tabs and terminal escapes.
            for line in diff.split('\n') {
                patch.push_str(&format!("\n│ {}", line.escape_debug()));
            }
            patch.push('\n');
            if patch.len() > REVIEW_LIMIT {
                return;
            }
        }
        self.patches.insert(id.into(), patch);
    }

    pub(super) fn activity(&mut self, method: &str, params: &Value) -> Option<Activity> {
        if method == "item/fileChange/patchUpdated" {
            self.set_patch(params["itemId"].as_str()?, &params["changes"]);
            return None;
        }
        if method == "item/commandExecution/outputDelta" {
            let row = self.commands.get_mut(params["itemId"].as_str()?)?;
            if row.detail.len() >= OUTPUT_LIMIT {
                return None;
            }
            row.detail.push_str(&label(
                params["delta"].as_str()?,
                OUTPUT_LIMIT - row.detail.len(),
            ));
            return Some(Activity::ToolStarted(row.clone()));
        }
        let item = &params["item"];
        let completed = method == "item/completed";
        let id = item["id"].as_str()?;
        let (title, kind) = match item["type"].as_str()? {
            "commandExecution" => (
                format!("$ {}", label(item["command"].as_str()?, 1024)),
                ToolKind::Tool,
            ),
            "fileChange" => {
                self.set_patch(
                    id,
                    if completed {
                        &Value::Null
                    } else {
                        &item["changes"]
                    },
                );
                let changes = item["changes"].as_array()?;
                let path = changes
                    .first()
                    .and_then(|c| c["path"].as_str())
                    .unwrap_or("files");
                (
                    format!(
                        "Disk patch · {} ({} files)",
                        label(path, 512),
                        changes.len()
                    ),
                    ToolKind::Edit,
                )
            }
            _ => return None,
        };
        let mut tool = ToolActivity {
            tool_call_id: id.into(),
            title: label(&title, 72),
            full_title: title,
            status: ToolStatus::InProgress,
            kind,
            detail: String::new(),
            picture: String::new(),
        };
        let command = item["type"] == "commandExecution";
        if !completed {
            if command && self.commands.len() < ITEM_LIMIT {
                self.commands.insert(id.into(), tool.clone());
            }
            return Some(Activity::ToolStarted(tool));
        }
        let exit = item["exitCode"].as_i64();
        tool.status = match item["status"].as_str() {
            Some("declined" | "cancelled") => ToolStatus::Cancelled,
            Some("completed") if exit.is_none_or(|code| code == 0) => ToolStatus::Completed,
            _ => ToolStatus::Failed,
        };
        if command {
            let prior = self.commands.remove(id);
            let output = item["aggregatedOutput"]
                .as_str()
                .or_else(|| prior.as_ref().map(|r| r.detail.as_str()))
                .unwrap_or_default();
            let status = exit.map_or_else(|| "Exit unknown".into(), |code| format!("Exit {code}"));
            tool.detail = format!("{} · {}", status, label(output, OUTPUT_LIMIT));
            tool.full_title = format!("{status} · {}", tool.full_title);
            tool.title = label(&tool.full_title, 72);
        }
        Some(Activity::ToolFinished(tool))
    }

    fn question(&self, method: &str, params: &Value) -> Option<String> {
        if !params["availableDecisions"].is_null()
            && !params["availableDecisions"]
                .as_array()?
                .iter()
                .any(|d| d == "accept")
        {
            return None;
        }
        let mut message = match method {
            "item/commandExecution/requestApproval" => {
                if !params["kind"].is_null() && params["kind"] != "command" {
                    return None;
                }
                let command = params["command"].as_str().filter(|s| !s.is_empty())?;
                let cwd = params["cwd"].as_str().filter(|s| !s.is_empty())?;
                format!("Allow this native command once? It may run outside the sandbox and change files on disk.\nCommand {command:?}\nDirectory {cwd:?}")
            }
            "item/fileChange/requestApproval" => {
                let patch = self.patches.get(params["itemId"].as_str()?)?;
                format!("Allow this native patch on disk? Editor undo does not cover it.\n{patch}")
            }
            _ => return None,
        };
        for key in [
            "environmentId",
            "grantRoot",
            "additionalPermissions",
            "networkApprovalContext",
            "reason",
        ] {
            if !params[key].is_null() {
                message.push_str(&format!("\n{key} {}", params[key]));
            }
        }
        // Never offer approval on a truncated or visually deceptive request.
        if message.len() > REVIEW_LIMIT
            || message.chars().any(|c| {
                (c.is_control() && c != '\n')
                    || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
        {
            return None;
        }
        Some(message)
    }
}

/// The command itself, without the `zsh -lc '…'` Codex wraps around it.
fn unwrapped(command: &str) -> String {
    let words = shlex::split(command).unwrap_or_default();
    if let [shell, flag, script] = words.as_slice() {
        let shell = shell.rsplit('/').next().unwrap_or_default();
        if matches!(shell, "bash" | "zsh" | "sh") && matches!(flag.as_str(), "-lc" | "-c") {
            return script.clone();
        }
    }
    command.to_string()
}

/// What Follow's terminal needs from a protocol message, if it is about a command.
pub(super) fn command_event(method: &str, params: &Value) -> Option<CommandEvent> {
    if method == "item/commandExecution/outputDelta" {
        return Some(CommandEvent::Output {
            id: params["itemId"].as_str()?.into(),
            text: params["delta"]
                .as_str()
                .filter(|text| !text.is_empty())?
                .into(),
        });
    }
    let item = &params["item"];
    // An interaction types into a command that already has its own item.
    if item["type"] != "commandExecution" || item["source"] == "unifiedExecInteraction" {
        return None;
    }
    let id = item["id"].as_str()?.to_string();
    if method == "item/started" {
        return Some(CommandEvent::Started {
            id,
            command: unwrapped(item["command"].as_str()?),
            cwd: item["cwd"].as_str().unwrap_or_default().into(),
        });
    }
    if method != "item/completed" {
        return None;
    }
    let exit = item["exitCode"].as_i64();
    Some(CommandEvent::Finished {
        id,
        output: item["aggregatedOutput"].as_str().map(str::to_string),
        outcome: match item["status"].as_str() {
            Some("declined" | "cancelled") => CommandOutcome::Cancelled,
            Some("completed") if exit.is_none_or(|code| code == 0) => CommandOutcome::Passed,
            _ => CommandOutcome::Failed(exit),
        },
        elapsed: item["durationMs"].as_u64().map(Duration::from_millis),
    })
}

pub(super) struct Answer {
    id: Value,
    session_id: String,
    token: Arc<AtomicBool>,
    accepted: bool,
}

impl Answer {
    pub(super) fn response(self, sessions: &mut HashMap<String, Session>) -> Option<Value> {
        let session = sessions.get_mut(&self.session_id)?;
        let questions = &mut session.native.as_mut()?.questions;
        let key = self.id.to_string();
        if !Arc::ptr_eq(&questions.get(&key)?.token, &self.token) {
            return None;
        }
        let accepted = self.accepted
            && !session.cancelled.load(Ordering::Relaxed)
            && !self.token.load(Ordering::Relaxed);
        questions.remove(&key);
        Some(
            json!({"id": self.id, "result": {"decision": if accepted { "accept" } else { "decline" }}}),
        )
    }
}

/// Do not wait on the UI in the protocol reader: stop and resolution events
/// must be able to withdraw the question while a dialog is open.
pub(super) fn ask<H: CodexToolHost>(
    message: &Value,
    sessions: &mut HashMap<String, Session>,
    host: Arc<Mutex<H>>,
    internal: mpsc::Sender<InternalEvent>,
) -> Option<()> {
    let id = message.get("id")?.clone();
    let params = &message["params"];
    let session_id = params["threadId"].as_str()?.to_owned();
    let session = sessions.get_mut(&session_id)?;
    let turn = session.red_turn?;
    if session.active_turn.as_deref() != Some(params["turnId"].as_str()?)
        || session.cancelled.load(Ordering::Relaxed)
    {
        return None;
    }
    let native = session.native.as_mut()?;
    if native.questions.len() >= ITEM_LIMIT {
        return None;
    }
    let body = native.question(message["method"].as_str()?, params)?;
    let message = format!("Codex session {session_id:?} · ↑/↓ to scroll\n{body}");
    let token = Arc::new(AtomicBool::new(false));
    native.questions.insert(
        id.to_string(),
        Question {
            token: Arc::clone(&token),
            item: params["itemId"].as_str()?.to_string(),
        },
    );
    tokio::spawn(async move {
        let response = timeout(
            crate::agent_tools::USER_DECISION_TOOL_TIMEOUT,
            dispatch_turn_tool(
                host.as_ref(),
                &token,
                &session_id,
                Some(turn),
                EditorToolCall::ApproveNative {
                    message,
                    command: None,
                    lasting: false,
                },
            ),
        )
        .await;
        let accepted = matches!(response, Ok(Ok(answer)) if answer["approved"] == true);
        let _ = internal
            .send(InternalEvent::Approval(Answer {
                id,
                session_id,
                token,
                accepted,
            }))
            .await;
    });
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_tools::{editor_tool_channel, EditorToolHost};

    #[tokio::test]
    async fn only_native_sidebar_threads_and_turns_inherit_execution_policy() {
        for (enabled, inline) in [(true, false), (false, false), (true, true)] {
            let mut harness = golden_support::Harness::new();
            harness.policy = AgentRuntimePolicy::default().with_native_execution(enabled);
            let cwd = PathBuf::from("/work");
            harness
                .command(if inline {
                    CodexCommand::InlineAssist {
                        cwd,
                        request_id: "question".into(),
                        prompt: "Explain".into(),
                        context: "target".into(),
                    }
                } else {
                    CodexCommand::NewSession { cwd }
                })
                .await;
            let mut saw_turn = false;
            let mut responder = |method: &str, params: &Value| match method {
                "config/read" => json!({"result":{"config":{"mcp_servers":{}}}}),
                "configRequirements/read" => json!({"result":{"requirements":null}}),
                "thread/start" | "turn/start" => {
                    let thread = method == "thread/start";
                    if enabled && !inline {
                        for key in [
                            "sandbox",
                            "sandboxPolicy",
                            "approvalPolicy",
                            "environments",
                            "baseInstructions",
                        ] {
                            assert!(params.get(key).is_none());
                        }
                        if thread {
                            assert_eq!(params["dynamicTools"], tool_definitions());
                            assert_eq!(params["developerInstructions"], NATIVE_GUIDANCE);
                        }
                    } else {
                        assert_eq!(params["environments"], json!([]));
                        assert_eq!(params["approvalPolicy"], "never");
                        if thread {
                            assert_eq!(params["sandbox"], "read-only");
                        } else {
                            assert_eq!(params["sandboxPolicy"]["type"], "readOnly");
                        }
                    }
                    if thread {
                        json!({"result":{"thread":{"id":"one"}}})
                    } else {
                        saw_turn = true;
                        json!({"result":{"turn":{"id":"t"}}})
                    }
                }
                _ => panic!("unexpected {method}"),
            };
            harness.serve(&mut responder).await;
            if !inline {
                harness
                    .command(CodexCommand::Prompt {
                        session_id: "one".into(),
                        turn: TurnId::mint(),
                        text: "Run tests".into(),
                        images: Vec::new(),
                    })
                    .await;
                harness.serve(&mut responder).await;
            }
            assert!(saw_turn);
        }
    }

    #[test]
    fn streamed_output_and_exit_code_are_visible_on_the_same_row() {
        let mut native = NativeTurn::default();
        let mut params =
            json!({"item":{"id":"a","type":"commandExecution","command":"cargo test"}});
        native.activity("item/started", &params);
        native.activity(
            "item/commandExecution/outputDelta",
            &json!({"itemId":"a","delta":"failed\n"}),
        );
        params["item"]["status"] = json!("completed");
        params["item"]["exitCode"] = json!(1);
        let Some(Activity::ToolFinished(row)) = native.activity("item/completed", &params) else {
            panic!()
        };
        assert_eq!(row.status, ToolStatus::Failed);
        assert_eq!(row.tool_call_id, "a");
        assert_eq!(row.detail, "Exit 1 · failed ");
        assert!(native.commands.is_empty());
    }

    #[test]
    fn follow_receives_the_command_its_raw_output_and_how_it_ended() {
        let item = json!({"id":"a","type":"commandExecution","command":"/bin/zsh -lc 'cargo test && echo \"it works\"'","cwd":"/work"});
        assert!(
            command_event("item/started", &json!({ "item": item }))
                == Some(CommandEvent::Started {
                    id: "a".into(),
                    command: "cargo test && echo \"it works\"".into(),
                    cwd: "/work".into(),
                })
        );
        let delta = json!({"itemId":"a","delta":"\u{1b}[31mred\u{1b}[0m\n"});
        assert!(
            command_event("item/commandExecution/outputDelta", &delta)
                == Some(CommandEvent::Output {
                    id: "a".into(),
                    text: "\u{1b}[31mred\u{1b}[0m\n".into(),
                })
        );
        for (status, exit, expected) in [
            ("completed", json!(0), CommandOutcome::Passed),
            ("completed", json!(2), CommandOutcome::Failed(Some(2))),
            ("failed", json!(101), CommandOutcome::Failed(Some(101))),
            ("failed", Value::Null, CommandOutcome::Failed(None)),
            ("declined", Value::Null, CommandOutcome::Cancelled),
        ] {
            let mut done = item.clone();
            done["status"] = json!(status);
            done["exitCode"] = exit;
            done["durationMs"] = json!(1500);
            let Some(CommandEvent::Finished {
                outcome, elapsed, ..
            }) = command_event("item/completed", &json!({ "item": done }))
            else {
                panic!("{status}")
            };
            assert_eq!(outcome, expected, "{status}");
            assert_eq!(elapsed, Some(Duration::from_millis(1500)));
        }
        let mut typed = item.clone();
        typed["source"] = json!("unifiedExecInteraction");
        assert!(command_event("item/started", &json!({ "item": typed })).is_none());
        assert!(command_event("item/started", &json!({"item":{"type":"fileChange"}})).is_none());
    }

    #[test]
    fn only_a_plain_shell_wrapper_is_removed_from_a_command() {
        assert_eq!(unwrapped("bash -c 'ls | wc'"), "ls | wc");
        for command in [
            "cargo test",
            "bash run.sh",
            "python -c 'print(1)'",
            "echo 'open",
        ] {
            assert_eq!(unwrapped(command), command);
        }
    }

    #[test]
    fn command_review_escapes_controls_and_never_approves_incomplete_details() {
        let native = NativeTurn::default();
        let method = "item/commandExecution/requestApproval";
        let mut params = json!({"command":"echo a\n\u{1b}[2Jrm a", "cwd":"/work"});
        let message = native.question(method, &params).unwrap();
        assert!(message.contains("echo a\\n") && message.contains("rm a"));
        assert!(!message.contains('\u{1b}'));
        params["availableDecisions"] = json!(["acceptForSession", "decline"]);
        assert!(native.question(method, &params).is_none());
        params["availableDecisions"] = Value::Null;
        params["command"] = json!("a".repeat(REVIEW_LIMIT));
        assert!(native.question(method, &params).is_none());
        params["command"] = Value::Null;
        assert!(native.question(method, &params).is_none());
    }

    #[test]
    fn patch_consent_requires_matching_bounded_changes() {
        let mut native = NativeTurn::default();
        let method = "item/fileChange/requestApproval";
        let context = json!({"itemId":"a","grantRoot":"/elsewhere"});
        assert!(native.question(method, &context).is_none());
        native.activity(
            "item/started",
            &json!({"item":{"id":"a","type":"fileChange","changes":[
                {"path":"main.py","diff":"+new","kind":{"type":"update"}}
            ]}}),
        );
        let question = native.question(method, &context).unwrap();
        assert!(
            question.contains("main.py")
                && question.contains("+new")
                && question.contains("/elsewhere")
        );
        native.activity(
            "item/fileChange/patchUpdated",
            &json!({"itemId":"a","changes":[
                {"path":"main.py","diff":"+".repeat(REVIEW_LIMIT),"kind":{"type":"update"}}
            ]}),
        );
        assert!(native.question(method, &context).is_none());
    }

    #[tokio::test]
    async fn only_a_current_one_shot_dialog_can_approve_a_native_command() {
        let session = Session {
            model_info: None,
            cwd: "/work".into(),
            active_turn: Some("turn".into()),
            red_turn: Some(TurnId::mint()),
            pending_interrupt_turn_id: None,
            cancelled: Arc::new(AtomicBool::new(false)),
            allow_sensitive_paths: false,
            kind: SessionKind::Agent,
            terminals: None,
            native: None,
        };
        let mut sessions = HashMap::from([("thread".into(), session)]);
        let (sender, mut tools) = editor_tool_channel(1);
        let host = Arc::new(Mutex::new(EditorToolHost::new(sender)));
        let (internal, mut answers) = mpsc::channel(1);
        let request = json!({"id":1,"method":"item/commandExecution/requestApproval","params":{
            "threadId":"thread","turnId":"turn","itemId":"c","command":"cargo test","cwd":"/work"
        }});
        assert!(ask(&request, &mut sessions, Arc::clone(&host), internal.clone()).is_none());
        sessions.get_mut("thread").unwrap().native = Some(NativeTurn::default());
        for (accept, withdraw, expected) in [
            (true, false, Some("accept")),
            (false, false, Some("decline")),
            (true, true, None),
        ] {
            ask(&request, &mut sessions, Arc::clone(&host), internal.clone()).unwrap();
            let tool = tools.recv().await.unwrap();
            assert!(
                matches!(tool.request.call,EditorToolCall::ApproveNative {message, ..} if message.contains("cargo test") && message.contains("/work"))
            );
            if withdraw {
                sessions
                    .get_mut("thread")
                    .unwrap()
                    .native
                    .as_mut()
                    .unwrap()
                    .resolved(&request["id"]);
                assert!(tool.response.is_expired());
            }
            tool.response.send(Ok(json!({"approved":accept}))).unwrap();
            let InternalEvent::Approval(answer) = answers.recv().await.unwrap() else {
                panic!()
            };
            assert_eq!(
                answer.response(&mut sessions),
                expected.map(|decision| json!({"id":1,"result":{"decision":decision}}))
            );
        }
    }
}
