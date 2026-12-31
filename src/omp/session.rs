//! One oh-my-pi RPC process and one ordered event stream per conversation.

use super::{
    approvals, content, history,
    launch::{catalog, split_model, validate_model, Launch, Process, LOGICAL_LIMIT, SETUP_TIMEOUT},
};
use crate::{
    agent_backend::{
        events::{
            Completion, Delivery, Event, Failure, FailureCause, QueryKind, ReplyBody, SessionEvent,
            TurnEnd, TurnEvent, TurnEventKind,
        },
        ids::{QueryId, SessionId, TurnId},
        types::{
            Activity, CommandEvent, CommandOutcome, ModelInfo, ModelResult, ModelSelection, Prompt,
        },
    },
    agent_conversation::{EDITOR_CONTEXT_PREFIX, RECAP_FOLLOW_UP, RECAP_PREFIX},
    agent_tools::{
        dispatch::{dispatch_turn_tool, tool_timeout, ToolContext, TOOL_CONTENT_BYTES},
        presentation, terminal,
        terminal_gate::{self, CommandPolicy},
        tool_error, EditorToolCall, EditorToolHost, USER_DECISION_TOOL_TIMEOUT,
    },
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use tokio::{
    sync::{mpsc, Mutex, OnceCell},
    task::JoinSet,
    time::{timeout, Instant},
};

pub(super) enum Command {
    Prompt(TurnId, Prompt),
    Interrupt(TurnId),
    Model(QueryId, ModelSelection),
}

pub(super) struct Session {
    pub launch: Launch,
    pub cwd: PathBuf,
    pub id: SessionId,
    pub host: EditorToolHost,
    pub events: mpsc::Sender<Event>,
}

struct Running {
    id: TurnId,
    accepted: bool,
    stopping: bool,
    yielded: bool,
    cancelled: Arc<AtomicBool>,
    answer: String,
    /// The user's settings for commands, read when the turn first needs them.
    policy: Arc<OnceCell<CommandPolicy>>,
}

struct ToolReply {
    request: String,
    turn: TurnId,
    activity: crate::agent_backend::types::ToolActivity,
    result: Value,
    is_error: bool,
}

struct Actor {
    session: Session,
    process: Process,
    model: ModelInfo,
    turn: Option<Running>,
    calls: JoinSet<ToolReply>,
    call_cancel: HashMap<String, Arc<AtomicBool>>,
    approvals: JoinSet<(String, bool)>,
    /// Commands for Red's terminals that the user agreed to.
    approved: terminal_gate::Approved,
    questions: HashMap<String, Question>,
}

struct Question {
    method: String,
    options: Vec<String>,
    cancelled: Arc<AtomicBool>,
}

fn failed(message: impl Into<String>) -> TurnEnd {
    TurnEnd::Failed(Failure {
        message: message.into(),
        cause: FailureCause::Agent,
        delivery: Delivery::Unconfirmed,
    })
}

impl Session {
    async fn send(&self, event: Event) -> Result<()> {
        self.events
            .send(event)
            .await
            .map_err(|_| anyhow::anyhow!("Editor closed"))
    }

    async fn emit(&self, turn: TurnId, kind: TurnEventKind) -> Result<()> {
        self.send(Event::Turn(TurnEvent {
            session: self.id.clone(),
            turn,
            kind,
        }))
        .await
    }

    pub async fn run(
        self,
        resume: bool,
        selection: Option<ModelSelection>,
        commands: mpsc::UnboundedReceiver<Command>,
    ) -> Result<()> {
        let (opening, resume_path) = if resume {
            let root = self
                .launch
                .session_dir
                .clone()
                .context("oh-my-pi session directory is unavailable")?;
            let cwd = self.cwd.clone();
            let id = self.id.clone();
            let (history, path) = tokio::task::spawn_blocking(move || {
                let path = history::locate(&root, &cwd, id.as_str())?;
                let history = history::read(&root, &cwd, id.as_str())?;
                Ok::<_, anyhow::Error>((history, path))
            })
            .await??;
            (
                SessionEvent::Restored {
                    session: self.id.clone(),
                    history,
                },
                Some(path),
            )
        } else {
            (
                SessionEvent::Created {
                    session: self.id.clone(),
                },
                None,
            )
        };
        let resume_target = resume_path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.id.as_str().to_string());
        let (mut process, model) = timeout(SETUP_TIMEOUT, async {
            let mut process = self
                .launch
                .start(
                    &self.cwd,
                    Some((resume_target.as_str(), resume)),
                    selection.as_ref(),
                )
                .await
                .with_context(|| {
                    if resume {
                        "Could not open this oh-my-pi conversation"
                    } else {
                        "Could not start oh-my-pi"
                    }
                })?;
            process.install_tools().await?;
            let (model, _) = catalog(&mut process).await?;
            Ok::<_, anyhow::Error>((process, model))
        })
        .await
        .context("oh-my-pi startup timed out")??;
        let model = if let Some(selection) = selection.as_ref() {
            apply_model(&mut process, selection).await?;
            catalog(&mut process).await?.0
        } else {
            model
        };
        self.send(Event::Session(opening)).await?;
        self.send(Event::Session(SessionEvent::ModelChanged {
            session: self.id.clone(),
            model: model.clone(),
        }))
        .await?;
        Actor {
            session: self,
            process,
            model,
            turn: None,
            calls: JoinSet::new(),
            call_cancel: HashMap::new(),
            approvals: JoinSet::new(),
            approved: Default::default(),
            questions: HashMap::new(),
        }
        .run(commands)
        .await
    }
}

async fn apply_model(process: &mut Process, choice: &ModelSelection) -> Result<()> {
    validate_model(choice)?;
    if choice.model != "default" {
        let (provider, model) = split_model(&choice.model)?;
        process
            .request(
                "set-model",
                json!({"type":"set_model","provider":provider,"modelId":model}),
            )
            .await?;
    }
    if let Some(effort) = &choice.effort {
        process
            .request(
                "set-thinking",
                json!({"type":"set_thinking_level","level":effort}),
            )
            .await?;
    }
    Ok(())
}

impl Actor {
    async fn run(&mut self, mut commands: mpsc::UnboundedReceiver<Command>) -> Result<()> {
        loop {
            tokio::select! {
                command = commands.recv() => match command {
                    Some(Command::Prompt(id, prompt)) => self.prompt(id, prompt).await?,
                    Some(Command::Interrupt(id)) => self.stop(id).await?,
                    Some(Command::Model(id, choice)) => self.select_model(id, choice).await?,
                    None => return Ok(()),
                },
                frame = self.process.read() => self.frame(frame?).await?,
                Some(answer) = self.approvals.join_next(), if !self.approvals.is_empty() => {
                    if let Ok((id, approved)) = answer {
                        self.answer_approval(&id, approved).await?;
                    }
                }
                Some(reply) = self.calls.join_next(), if !self.calls.is_empty() => {
                    let reply = reply.context("An oh-my-pi tool request failed")?;
                    self.call_cancel.remove(&reply.request);
                    if self.turn.as_ref().is_some_and(|turn| turn.id == reply.turn) {
                        self.session
                            .emit(reply.turn, TurnEventKind::Activity(Activity::ToolFinished(reply.activity)))
                            .await?;
                    }
                    // oh-my-pi is still waiting for the result after the turn has ended.
                    self.process.write(json!({
                        "type":"host_tool_result",
                        "id": reply.request,
                        "result": reply.result,
                        "isError": reply.is_error,
                    })).await?;
                }
            }
        }
    }

    async fn prompt(&mut self, id: TurnId, prompt: Prompt) -> Result<()> {
        ensure!(self.turn.is_none(), "Overlapping oh-my-pi turns");
        let text = match prompt.recap {
            Some(recap) => format!("{RECAP_PREFIX}\n{recap}{RECAP_FOLLOW_UP}{}", prompt.text),
            None => prompt.text,
        };
        let context = prompt.context.map_or_else(String::new, |context| {
            format!(
                "\n\n{EDITOR_CONTEXT_PREFIX}{}:\n{}",
                context.uri, context.text
            )
        });
        let (text, images) = content::message(text, &context, prompt.images).await;
        self.turn = Some(Running {
            id,
            accepted: false,
            stopping: false,
            yielded: false,
            cancelled: Arc::new(AtomicBool::new(false)),
            answer: String::new(),
            policy: Default::default(),
        });
        let mut payload = json!({"id": id.to_string(), "type":"prompt", "message": text});
        if !images.is_empty() {
            payload["images"] = Value::Array(images);
        }
        // A frame over the limit would drop the worker. Fail only this turn.
        if serde_json::to_vec(&payload)?.len() >= LOGICAL_LIMIT {
            return self
                .close(failed(
                    "This prompt and its images are too large for oh-my-pi",
                ))
                .await;
        }
        self.process.write(payload).await
    }

    async fn stop(&mut self, id: TurnId) -> Result<()> {
        let Some(turn) = self
            .turn
            .as_mut()
            .filter(|turn| turn.id == id && !turn.stopping)
        else {
            return Ok(());
        };
        turn.stopping = true;
        turn.cancelled.store(true, Ordering::Relaxed);
        for cancelled in self.call_cancel.values() {
            cancelled.store(true, Ordering::Relaxed);
        }
        self.process
            .write(json!({"id": format!("stop-{id}"), "type":"abort"}))
            .await?;
        self.session.emit(id, TurnEventKind::StopRequested).await
    }

    async fn select_model(&mut self, id: QueryId, choice: ModelSelection) -> Result<()> {
        let result = async {
            ensure!(
                self.turn.is_none(),
                "Wait for the current oh-my-pi turn before changing models"
            );
            apply_model(&mut self.process, &choice).await?;
            let (model, _) = catalog(&mut self.process).await?;
            self.model = model.clone();
            self.session
                .send(Event::Session(SessionEvent::ModelChanged {
                    session: self.session.id.clone(),
                    model,
                }))
                .await?;
            Ok::<_, anyhow::Error>(ReplyBody::Model(ModelResult::Selected {
                confirmed: Some(self.model.clone()),
            }))
        }
        .await;
        self.session
            .send(Event::Reply {
                id,
                kind: QueryKind::SetModel,
                result: result.map_err(|error| error.to_string()),
            })
            .await
    }

    async fn frame(&mut self, frame: Value) -> Result<()> {
        match frame["type"].as_str().unwrap_or_default() {
            "host_tool_call" => return self.tool(frame).await,
            "host_tool_cancel" => {
                if let Some(target) = frame["targetId"].as_str() {
                    if let Some(cancelled) = self.call_cancel.get(target) {
                        cancelled.store(true, Ordering::Relaxed);
                    }
                }
                return Ok(());
            }
            "extension_ui_request" => return self.ui(frame).await,
            "response" => return self.response(&frame).await,
            "prompt_result" => return self.finish(&frame).await,
            "session_settled" => return self.settle().await,
            _ => {}
        }
        let Some(turn) = self.turn.as_mut() else {
            return Ok(());
        };
        if !turn.accepted {
            return Ok(());
        }
        match frame["type"].as_str().unwrap_or_default() {
            "message_update" => {
                let event = &frame["assistantMessageEvent"];
                if event["type"] == "text_delta" {
                    if let Some(delta) = event["delta"].as_str() {
                        ensure!(
                            turn.answer.len() + delta.len() <= 4 * 1024 * 1024,
                            "oh-my-pi answer exceeds the text limit"
                        );
                        turn.answer.push_str(delta);
                        let id = turn.id;
                        self.session
                            .emit(id, TurnEventKind::Delta(delta.into()))
                            .await?;
                    }
                } else if event["type"] == "thinking_delta" {
                    let id = turn.id;
                    self.session
                        .emit(id, TurnEventKind::Activity(Activity::Thought))
                        .await?;
                }
            }
            "message_end" if frame["message"]["role"] == "assistant" => {
                return self.deliver_answer().await;
            }
            "tool_execution_start" => {
                let name = frame["toolName"].as_str().unwrap_or("tool");
                if !is_host_tool(name) {
                    let id = frame["toolCallId"].as_str().unwrap_or(name);
                    let activity =
                        presentation::started(id, name, &frame["args"], &self.session.cwd);
                    let turn_id = turn.id;
                    if name == "bash" {
                        if let Some(command) = frame["args"]["command"].as_str() {
                            self.session
                                .emit(
                                    turn_id,
                                    TurnEventKind::Command(CommandEvent::Started {
                                        id: id.into(),
                                        command: command.into(),
                                        cwd: self.session.cwd.to_string_lossy().into(),
                                    }),
                                )
                                .await?;
                        }
                    }
                    self.session
                        .emit(
                            turn_id,
                            TurnEventKind::Activity(Activity::ToolStarted(activity)),
                        )
                        .await?;
                }
            }
            "tool_execution_update" => {
                let name = frame["toolName"].as_str().unwrap_or("tool");
                if name == "bash" {
                    if let (Some(id), Some(text)) = (
                        frame["toolCallId"].as_str(),
                        command_text(&frame["partialResult"]),
                    ) {
                        let turn_id = turn.id;
                        self.session
                            .emit(
                                turn_id,
                                TurnEventKind::Command(CommandEvent::Output {
                                    id: id.into(),
                                    text,
                                }),
                            )
                            .await?;
                    }
                }
            }
            "tool_execution_end" => {
                let name = frame["toolName"].as_str().unwrap_or("tool");
                if !is_host_tool(name) {
                    let id = frame["toolCallId"].as_str().unwrap_or(name);
                    let mut activity =
                        presentation::started(id, name, &frame["args"], &self.session.cwd);
                    let failed = frame["isError"] == true;
                    activity.status = if failed {
                        crate::agent_backend::types::ToolStatus::Failed
                    } else {
                        crate::agent_backend::types::ToolStatus::Completed
                    };
                    let output = command_text(&frame["result"]);
                    if let Some(text) = &output {
                        activity.detail = presentation::label(text, 2048);
                    }
                    let turn_id = turn.id;
                    if name == "bash" {
                        self.session
                            .emit(
                                turn_id,
                                TurnEventKind::Command(CommandEvent::Finished {
                                    id: id.into(),
                                    output,
                                    outcome: if turn.stopping {
                                        CommandOutcome::Cancelled
                                    } else if failed {
                                        CommandOutcome::Failed(None)
                                    } else {
                                        CommandOutcome::Passed
                                    },
                                    elapsed: None,
                                }),
                            )
                            .await?;
                    }
                    self.session
                        .emit(
                            turn_id,
                            TurnEventKind::Activity(Activity::ToolFinished(activity)),
                        )
                        .await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn response(&mut self, frame: &Value) -> Result<()> {
        let Some(turn) = self.turn.as_mut() else {
            return Ok(());
        };
        if frame["id"] == turn.id.to_string() && frame["command"] == "prompt" {
            if frame["success"] != true {
                let message = frame["error"]
                    .as_str()
                    .unwrap_or("oh-my-pi rejected the prompt")
                    .to_string();
                return self.close(failed(message)).await;
            }
            if !turn.accepted {
                turn.accepted = true;
                let id = turn.id;
                self.session.emit(id, TurnEventKind::Accepted).await?;
            }
            if frame["data"]["agentInvoked"] == false {
                return self.close(TurnEnd::Completed(Completion::EndTurn)).await;
            }
        }
        if turn.stopping && frame["command"] == "abort" && frame["success"] != true {
            turn.stopping = false;
            // Calls already running keep the cancelled token. Later calls get a fresh one.
            turn.cancelled = Arc::new(AtomicBool::new(false));
            let id = turn.id;
            let message = frame["error"]
                .as_str()
                .unwrap_or("oh-my-pi refused the stop")
                .to_string();
            self.session
                .emit(id, TurnEventKind::StopFailed { message })
                .await?;
        }
        Ok(())
    }

    async fn finish(&mut self, frame: &Value) -> Result<()> {
        let Some(turn) = self.turn.as_ref() else {
            return Ok(());
        };
        if frame["id"] != turn.id.to_string() {
            return Ok(());
        }
        let outcome = if turn.stopping || frame["status"] == "aborted" {
            TurnEnd::Stopped
        } else if frame["status"] == "completed" {
            TurnEnd::Completed(Completion::EndTurn)
        } else {
            let message = frame["error"]["message"]
                .as_str()
                .unwrap_or("oh-my-pi failed")
                .to_string();
            failed(message)
        };
        // A yield is not the end. Background work can still wake the agent.
        if frame["sessionSettled"] == false && matches!(outcome, TurnEnd::Completed(_)) {
            if let Some(turn) = self.turn.as_mut() {
                turn.yielded = true;
            }
            return self.deliver_answer().await;
        }
        self.deliver_answer().await?;
        self.close(outcome).await
    }

    async fn settle(&mut self) -> Result<()> {
        let Some(turn) = self.turn.as_ref().filter(|turn| turn.yielded) else {
            return Ok(());
        };
        let outcome = if turn.stopping {
            TurnEnd::Stopped
        } else {
            TurnEnd::Completed(Completion::EndTurn)
        };
        self.deliver_answer().await?;
        self.close(outcome).await
    }

    async fn deliver_answer(&mut self) -> Result<()> {
        let Some(turn) = self.turn.as_mut() else {
            return Ok(());
        };
        if turn.answer.is_empty() {
            return Ok(());
        }
        let text = std::mem::take(&mut turn.answer);
        let id = turn.id;
        self.session
            .emit(id, TurnEventKind::MessageDone(text))
            .await
    }

    async fn close(&mut self, outcome: TurnEnd) -> Result<()> {
        let Some(turn) = self.turn.take() else {
            return Ok(());
        };
        turn.cancelled.store(true, Ordering::Relaxed);
        for cancelled in self.call_cancel.values() {
            cancelled.store(true, Ordering::Relaxed);
        }
        self.call_cancel.clear();
        self.approvals.abort_all();
        self.questions.clear();
        self.session
            .emit(turn.id, TurnEventKind::End(outcome))
            .await
    }

    async fn ui(&mut self, frame: Value) -> Result<()> {
        let method = frame["method"].as_str().unwrap_or_default();
        if matches!(
            method,
            "notify" | "setStatus" | "setWidget" | "set_editor_text" | "open_url"
        ) {
            return Ok(());
        }
        let Some(id) = frame["id"].as_str().map(str::to_owned) else {
            return Ok(());
        };
        if method == "cancel" {
            if let Some(target) = frame["targetId"].as_str() {
                if let Some(question) = self.questions.remove(target) {
                    question.cancelled.store(true, Ordering::Relaxed);
                }
            }
            return Ok(());
        }
        let Some(turn) = self.turn.as_ref().filter(|turn| !turn.stopping) else {
            return self.decline(&id).await;
        };
        if !matches!(method, "select" | "confirm") || self.questions.len() >= 32 {
            return self.decline(&id).await;
        }
        let title = frame["title"].as_str().unwrap_or("oh-my-pi");
        let detail = frame["message"].as_str().unwrap_or("");
        let command = frame["title"]
            .as_str()
            .and_then(|title| title.split_once("\nCommand: "))
            .map(|(_, command)| command.to_string());
        let message = if detail.is_empty() {
            format!("{title}\nWorkspace {:?}", self.session.cwd)
        } else {
            format!("{title}\n{detail}\nWorkspace {:?}", self.session.cwd)
        };
        if message.len() > 16 * 1024 {
            return self.decline(&id).await;
        }
        let options = frame["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|option| option.as_str().map(str::to_owned))
            .collect();
        let cancelled = Arc::new(AtomicBool::new(false));
        self.questions.insert(
            id.clone(),
            Question {
                method: method.to_owned(),
                options,
                cancelled: Arc::clone(&cancelled),
            },
        );
        let host = self.session.host.clone();
        let session = self.session.id.to_string();
        let turn = turn.id;
        self.approvals.spawn(async move {
            let result = timeout(
                USER_DECISION_TOOL_TIMEOUT,
                dispatch_turn_tool(
                    &Mutex::new(host),
                    &cancelled,
                    &session,
                    Some(turn),
                    EditorToolCall::ApproveNative {
                        message,
                        command,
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
        Ok(())
    }

    async fn answer_approval(&mut self, id: &str, approved: bool) -> Result<()> {
        let Some(question) = self.questions.remove(id) else {
            return Ok(());
        };
        if question.cancelled.load(Ordering::Relaxed) {
            return self.decline(id).await;
        }
        let reply = if question.method == "confirm" {
            json!({"type":"extension_ui_response","id": id, "confirmed": approved})
        } else if let Some(value) = choice(&question.options, approved) {
            json!({"type":"extension_ui_response","id": id, "value": value})
        } else {
            return self.decline(id).await;
        };
        self.process.write(reply).await
    }

    async fn decline(&mut self, id: &str) -> Result<()> {
        self.process
            .write(json!({"type":"extension_ui_response","id": id, "cancelled": true}))
            .await
    }

    async fn tool(&mut self, frame: Value) -> Result<()> {
        let request = frame["id"].as_str().unwrap_or_default().to_string();
        let Some(turn) = self
            .turn
            .as_ref()
            .filter(|turn| turn.accepted && !turn.stopping)
        else {
            return self
                .process
                .write(json!({
                    "type":"host_tool_result",
                    "id": request,
                    "isError": true,
                    "result": {"content":[{"type":"text","text":"No active Red turn"}]},
                }))
                .await;
        };
        let name = frame["toolName"].as_str().unwrap_or_default().to_string();
        let arguments = frame["arguments"].clone();
        ensure!(
            arguments.is_object() && !request.is_empty(),
            "Invalid host tool call"
        );
        ensure!(self.calls.len() < 32, "Too many oh-my-pi tool calls");
        let call_id = frame["toolCallId"].as_str().unwrap_or(&request).to_string();
        let mut activity = presentation::started(&call_id, &name, &arguments, &self.session.cwd);
        let turn_id = turn.id;
        self.session
            .emit(
                turn_id,
                TurnEventKind::Activity(Activity::ToolStarted(activity.clone())),
            )
            .await?;
        let cancelled = Arc::new(AtomicBool::new(turn.cancelled.load(Ordering::Relaxed)));
        self.call_cancel
            .insert(request.clone(), Arc::clone(&cancelled));
        let session = self.session.id.clone();
        let host = Mutex::new(self.session.host.clone());
        let cwd = self.session.cwd.clone();
        let allow = self.session.launch.allow_sensitive_paths;
        let approved = self.approved.clone();
        let policy = Arc::clone(&turn.policy);
        let command = self.session.launch.command.clone();
        self.calls.spawn(async move {
            let started = Instant::now();
            let context = ToolContext {
                session_id: session.as_str(),
                turn: Some(turn_id),
                cancelled: Arc::clone(&cancelled),
                cwd: cwd.clone(),
                allow_sensitive_paths: allow,
            };
            let labels = tool_error::context(&arguments);
            let is_terminal = terminal::is_tool(&name);
            let call = async {
                if is_terminal {
                    let read = || approvals::policy(&command, &cwd);
                    let policy = async { policy.get_or_init(read).await.clone() };
                    terminal_gate::call(context, &host, &approved, policy, &name, arguments).await
                } else {
                    context.call(&host, &name, arguments).await
                }
            };
            let result = timeout(tool_timeout(&name), call)
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Editor tool timed out")))
                .and_then(|value| {
                    ensure!(!cancelled.load(Ordering::Relaxed), "Editor tool cancelled");
                    let text = serde_json::to_string(&value)?;
                    ensure!(
                        text.len() <= TOOL_CONTENT_BYTES,
                        "Editor tool result too large"
                    );
                    activity.status = crate::agent_backend::types::ToolStatus::Completed;
                    activity.detail = format!("{} ms", started.elapsed().as_millis());
                    presentation::edit_outcome(&mut activity, &value);
                    if is_terminal {
                        presentation::terminal_outcome(&mut activity, &value);
                    }
                    Ok(text)
                });
            let is_error = result.is_err();
            let text = match result {
                Ok(value) => value,
                Err(error) => {
                    activity.status = if cancelled.load(Ordering::Relaxed) {
                        crate::agent_backend::types::ToolStatus::Cancelled
                    } else {
                        crate::agent_backend::types::ToolStatus::Failed
                    };
                    activity.detail = presentation::label(&error.to_string(), 2048);
                    tool_error::encode(&name, &labels, activity.detail.clone())
                }
            };
            ToolReply {
                request,
                turn: turn_id,
                activity,
                result: json!({"content":[{"type":"text","text": text}]}),
                is_error,
            }
        });
        Ok(())
    }
}

fn choice(options: &[String], approved: bool) -> Option<&str> {
    let wanted: &[&str] = if approved {
        &["Approve", "Allow once", "Allow"]
    } else {
        &["Deny", "Reject"]
    };
    wanted.iter().copied().find_map(|label| {
        options
            .iter()
            .find(|option| option.as_str() == label)
            .map(String::as_str)
    })
}

fn command_text(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return Some(text.to_string());
    }
    let text = value["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("");
    if !text.is_empty() {
        return Some(text);
    }
    value["output"].as_str().map(str::to_owned)
}

fn is_host_tool(name: &str) -> bool {
    terminal_gate::tools()
        .iter()
        .any(|tool| tool["name"] == name)
}

#[cfg(test)]
mod tests {
    use super::{choice, command_text};
    use serde_json::json;

    #[test]
    fn approval_picks_only_a_known_option() {
        let options = ["Approve".into(), "Deny".into()];
        assert_eq!(choice(&options, true), Some("Approve"));
        assert_eq!(choice(&options, false), Some("Deny"));
        assert_eq!(choice(&["Yes".into()], true), None);
    }

    #[test]
    fn command_output_reads_text_blocks_and_ignores_empty_results() {
        assert_eq!(command_text(&json!("done")).as_deref(), Some("done"));
        assert_eq!(
            command_text(&json!({"content":[{"text":"a"},{"text":"b"}]})).as_deref(),
            Some("ab")
        );
        assert_eq!(command_text(&json!({"content":[]})), None);
    }
}
