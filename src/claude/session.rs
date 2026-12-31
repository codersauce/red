//! One process and one ordered stream of events per Agent conversation.
use super::{
    history,
    launch::{validate_model, Launch, Process, SETUP_TIMEOUT},
    native::NativeTools,
    rules,
};
use crate::{
    agent_backend::{
        events::{
            Completion, Delivery, Event, Failure, FailureCause, QueryKind, ReplyBody, SessionEvent,
            TurnEnd, TurnEvent, TurnEventKind,
        },
        ids::{QueryId, SessionId, TurnId},
        types::{
            Activity, CommandEvent, ModelInfo, ModelResult, ModelSelection, Prompt, ToolActivity,
            ToolStatus,
        },
    },
    agent_conversation::{EDITOR_CONTEXT_PREFIX, RECAP_FOLLOW_UP, RECAP_PREFIX},
    agent_tools::{
        command_rules::Rules,
        dispatch::{tool_timeout, ToolContext, TOOL_CONTENT_BYTES},
        presentation,
        terminal_gate::{self, CommandPolicy},
        tool_error, EditorToolHost,
    },
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use tokio::{
    sync::{mpsc, Mutex},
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
    cancelled: Arc<AtomicBool>,
    interrupt: Option<Interrupt>,
    // A forwarded tools/call has no prompt UUID. Bind its tool-use ID,
    // name and arguments to an assistant block from this turn.
    offered: HashMap<String, Value>,
    seen: HashSet<String>,
    answer: String,
}

struct Interrupt {
    id: String,
    deadline: Instant,
    confirmed: bool,
    result: Option<TurnEnd>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

struct ToolReply {
    request: String,
    rpc: Value,
    turn: TurnId,
    activity: ToolActivity,
    result: Value,
}

struct Actor {
    session: Session,
    process: Process,
    authorized: HashSet<String>,
    native_names: HashSet<String>,
    turn: Option<Running>,
    calls: JoinSet<ToolReply>,
    native: NativeTools,
    /// Commands the user agreed to in this conversation.
    approved: terminal_gate::Approved,
    /// The user's rules for commands, as of the current turn.
    rules: Arc<Rules>,
    rules_request: String,
    model: ModelInfo,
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
        // Two Red windows may browse the same history. Only one can drive
        // a particular conversation, including while it is being restored.
        crate::private_storage::ensure_private_directory(
            &self.launch.locks,
            "Claude session locks",
        )?;
        let lock = self.launch.locks.join(format!("{}.lock", self.id));
        let _claim = crate::private_storage::WorkspaceLock::try_acquire(&lock)?
            .context("Claude conversation is open in another Red window")?;
        let opening = if resume {
            let config = self
                .launch
                .config_dir
                .clone()
                .context("Claude settings directory is unavailable")?;
            let cwd = self.cwd.clone();
            let id = self.id.clone();
            let entrypoint = self.launch.entrypoint();
            let history = tokio::task::spawn_blocking(move || {
                history::read(&config, &cwd, id.as_str(), entrypoint)
            })
            .await?
            .context("Cannot resume this Claude conversation in the current workspace")?;
            SessionEvent::Restored {
                session: self.id.clone(),
                history,
            }
        } else {
            SessionEvent::Created {
                session: self.id.clone(),
            }
        };
        let (process, model) = timeout(SETUP_TIMEOUT, async {
            let mut process = self
                .launch
                .start(
                    &self.cwd,
                    Some((self.id.as_str(), resume)),
                    selection.as_ref(),
                )
                .await?;
            let catalog = process.initialize().await?;
            Ok::<_, anyhow::Error>((process, catalog.info))
        })
        .await
        .context("Claude Code startup timed out")??;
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
            native: Default::default(),
            approved: Default::default(),
            rules: Default::default(),
            rules_request: String::new(),
            authorized: HashSet::new(),
            native_names: HashSet::new(),
        }
        .run(commands)
        .await
    }
}

impl Actor {
    async fn run(&mut self, mut commands: mpsc::UnboundedReceiver<Command>) -> Result<()> {
        loop {
            let deadline = self
                .turn
                .as_ref()
                .and_then(|t| t.interrupt.as_ref().map(|s| s.deadline));
            tokio::select! {
                command=commands.recv()=>match command {
                    Some(Command::Prompt(id,prompt))=> self.prompt(id,prompt).await?,
                    Some(Command::Interrupt(id))=> self.stop(id).await?,
                    Some(Command::Model(id,choice))=>self.select_model(id,choice).await?,
                    None=>return Ok(()),
                },
                f=self.process.read()=>self.frame(f?).await?,
                Some(answer)=self.native.answers.join_next(), if !self.native.answers.is_empty()=> {
                    if let Ok((id, approved)) = answer {
                        if let Some(response) = self.native.answer(&id, approved) {
                            self.process.write(response).await?;
                        }
                    }
                },
                Some(call)=self.calls.join_next(),if !self.calls.is_empty()=> {
                    let reply=call.context("A Claude tool request failed")?;
                    if self.turn.as_ref().is_some_and(|t|t.id==reply.turn) {
                        self.session.emit(reply.turn,TurnEventKind::Activity(Activity::ToolFinished(reply.activity))).await?;
                        self.process.mcp_reply(&reply.request,&reply.rpc,reply.result).await?;
                    }
                },
                _=tokio::time::sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some()=> {
                    anyhow::bail!("Claude Code did not finish stopping the turn")
                }
            }
        }
    }

    async fn select_model(&mut self, id: QueryId, choice: ModelSelection) -> Result<()> {
        let result = async {
            ensure!(
                self.turn.is_none(),
                "Wait for the current Claude turn before changing models"
            );
            validate_model(&choice)?;
            self.process
                .request(json!({"subtype":"set_model","model":choice.model}))
                .await?;
            self.process.request(json!({"subtype":"apply_flag_settings","settings":{"effortLevel":choice.effort}})).await?;
            self.model = self.process.model_info().await?;
            self.session
                .send(Event::Session(SessionEvent::ModelChanged {
                    session: self.session.id.clone(),
                    model: self.model.clone(),
                }))
                .await?;
            Ok::<_, anyhow::Error>(ReplyBody::Model(ModelResult::Selected {
                confirmed: Some(self.model.clone()),
            }))
        };
        let result = timeout(SETUP_TIMEOUT, result)
            .await
            .context("Claude model change timed out")?;
        self.session
            .send(Event::Reply {
                id,
                kind: QueryKind::SetModel,
                result: result.map_err(|e| e.to_string()),
            })
            .await
    }

    async fn prompt(&mut self, id: TurnId, prompt: Prompt) -> Result<()> {
        ensure!(self.turn.is_none(), "Overlapping Claude turns");
        let mut text = match prompt.recap {
            Some(recap) => format!("{RECAP_PREFIX}\n{recap}{RECAP_FOLLOW_UP}{}", prompt.text),
            None => prompt.text,
        };
        if let Some(context) = prompt.context {
            text.push_str(&format!(
                "\n\n{EDITOR_CONTEXT_PREFIX}{}:\n{}",
                context.uri, context.text
            ));
        }
        let message = super::content::user_message(
            self.session.id.as_str(),
            &id.to_string(),
            text,
            prompt.images,
        )
        .await;
        self.turn = Some(Running {
            id,
            accepted: false,
            cancelled: Arc::new(AtomicBool::new(false)),
            interrupt: None,
            offered: HashMap::new(),
            seen: HashSet::new(),
            answer: String::new(),
        });
        // The user can change the rules at any time. The answer comes before the first
        // command of this turn, and until then every command is a doubt.
        self.rules = Default::default();
        self.rules_request = uuid::Uuid::new_v4().to_string();
        self.process
            .control(&self.rules_request, json!({"subtype":"get_settings"}))
            .await?;
        self.process.write(message).await
    }

    async fn stop(&mut self, id: TurnId) -> Result<()> {
        let Some(turn) = self
            .turn
            .as_mut()
            .filter(|t| t.id == id && t.interrupt.is_none())
        else {
            return Ok(());
        };
        turn.cancelled.store(true, Ordering::Relaxed);
        turn.offered.clear();
        self.native.stop();
        let nonce = uuid::Uuid::new_v4().to_string();
        self.process
            .control(&nonce, json!({"subtype":"interrupt","cancel_queued":true}))
            .await?;
        turn.interrupt = Some(Interrupt {
            id: nonce,
            deadline: Instant::now() + SETUP_TIMEOUT,
            confirmed: false,
            result: None,
        });
        self.session.emit(id, TurnEventKind::StopRequested).await
    }

    /// A result can race the receipt. Deciding only after both arrive keeps
    /// provider errors distinct from accepted interrupts. A cancelled prompt
    /// still in the input queue has no result at all.
    async fn receipt(&mut self, reply: &Value) -> Result<()> {
        let Some(turn) = &mut self.turn else {
            return Ok(());
        };
        let Some(stop) = turn
            .interrupt
            .as_mut()
            .filter(|s| !s.confirmed && reply["request_id"] == s.id)
        else {
            return Ok(());
        };
        let receipt = &reply["response"];
        let listed = |key: &str| {
            receipt[key]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|v| *v == turn.id.to_string()))
        };
        let result = stop.result.take();
        if reply["subtype"] == "success"
            && receipt["still_queued"].is_array()
            && !listed("still_queued")
        {
            stop.confirmed = true;
            if listed("cancelled") || result.is_some() {
                self.end(TurnEnd::Stopped).await?;
            }
        } else if let Some(result) = result {
            self.end(result).await?;
        } else {
            turn.interrupt = None;
            turn.cancelled = Arc::new(AtomicBool::new(false));
            self.session
                .emit(
                    turn.id,
                    TurnEventKind::StopFailed {
                        message: "Claude Code refused to stop. Try Ctrl-C again.".into(),
                    },
                )
                .await?;
        }
        Ok(())
    }

    async fn end(&mut self, outcome: TurnEnd) -> Result<()> {
        let Some(turn) = self.turn.take() else {
            return Ok(());
        };
        turn.cancelled.store(true, Ordering::Relaxed);
        self.calls.shutdown().await;
        for tool in std::mem::take(&mut self.native).unfinished() {
            self.session
                .emit(
                    turn.id,
                    TurnEventKind::Activity(Activity::ToolFinished(tool)),
                )
                .await?;
        }
        if matches!(outcome, TurnEnd::Completed(_)) && !turn.answer.is_empty() {
            self.session
                .emit(turn.id, TurnEventKind::MessageDone(turn.answer.clone()))
                .await?;
        }
        self.session
            .emit(turn.id, TurnEventKind::End(outcome))
            .await
    }

    async fn frame(&mut self, f: Value) -> Result<()> {
        let tag = f["type"].as_str().unwrap_or_default();
        match tag {
            "control_cancel_request" => {
                if let Some(id) = f["request_id"].as_str() {
                    self.native.cancel(id);
                }
                return Ok(());
            }
            "control_response" if f["response"]["request_id"] == self.rules_request => {
                self.rules = Arc::new(rules::from_settings(&f["response"]["response"]));
                return Ok(());
            }
            "control_response" => return self.receipt(&f["response"]).await,
            "control_request" => return self.control(&f).await,
            "system" if f["subtype"] == "init" => {
                self.process.validate(&f, self.session.id.as_str())?;
                self.native_names = f["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|name| !name.starts_with("mcp__"))
                    .map(str::to_owned)
                    .collect();
                self.authorized = f["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|v| v.as_str().and_then(|n| n.strip_prefix("mcp__red__")))
                    .map(str::to_owned)
                    .collect();
                if let Some(model) = f["model"].as_str().filter(|m| *m != self.model.model) {
                    self.model.model = presentation::label(model, 256);
                    self.session
                        .send(Event::Session(SessionEvent::ModelChanged {
                            session: self.session.id.clone(),
                            model: self.model.clone(),
                        }))
                        .await?;
                }
                return Ok(());
            }
            _ => {}
        }
        let Some(turn) = &mut self.turn else {
            return Ok(());
        };
        if f["session_id"] != self.session.id.as_str()
            || !f["parent_tool_use_id"].is_null()
            || f["user_message_uuid"]
                .as_str()
                .is_some_and(|u| u != turn.id.to_string())
        {
            return Ok(());
        }
        match tag {
            "user"
                if f["isReplay"] == true && f["uuid"] == turn.id.to_string() && !turn.accepted =>
            {
                turn.accepted = true;
                self.session.emit(turn.id, TurnEventKind::Accepted).await?;
            }
            "user" if turn.accepted && f["isReplay"] != true => {
                for block in f["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"] == "tool_result" {
                        if let Some(id) = block["tool_use_id"].as_str() {
                            turn.offered.remove(id);
                        }
                        if let Some(tool) = self.native.finish(
                            block,
                            f["tool_use_result"]["interrupted"] == true || turn.interrupt.is_some(),
                        ) {
                            if let Some(event) = NativeTools::command_finished(&tool, block) {
                                self.session
                                    .emit(turn.id, TurnEventKind::Command(event))
                                    .await?;
                            }
                            self.session
                                .emit(
                                    turn.id,
                                    TurnEventKind::Activity(Activity::ToolFinished(tool)),
                                )
                                .await?;
                        }
                    }
                }
            }
            "stream_event"
                if turn.accepted && !self.authorized.is_empty() && turn.interrupt.is_none() =>
            {
                let event = &f["event"];
                if event["delta"]["type"] == "text_delta" {
                    if let Some(text) = event["delta"]["text"].as_str() {
                        self.session
                            .emit(turn.id, TurnEventKind::Delta(text.into()))
                            .await?;
                    }
                } else if event["type"] == "content_block_start"
                    && event["content_block"]["type"] == "thinking"
                {
                    self.session
                        .emit(turn.id, TurnEventKind::Activity(Activity::Thought))
                        .await?;
                }
            }
            "assistant"
                if turn.accepted && !self.authorized.is_empty() && turn.interrupt.is_none() =>
            {
                for block in f["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"] == "text" {
                        let text = block["text"].as_str().unwrap_or_default();
                        if !turn.answer.is_empty() {
                            turn.answer.push_str("\n\n");
                        }
                        ensure!(
                            turn.answer.len() + text.len() <= 4 * 1024 * 1024,
                            "Claude answer exceeds the text limit"
                        );
                        turn.answer.push_str(text);
                    }
                    if block["type"] == "tool_use" {
                        let id = block["id"].as_str().context("Missing Claude tool ID")?;
                        ensure!(
                            turn.seen.len() < 4096 && turn.offered.len() < 32 && id.len() <= 256,
                            "Too many Claude tool calls"
                        );
                        if turn.seen.insert(id.to_string())
                            && serde_json::to_vec(block)?.len() <= TOOL_CONTENT_BYTES
                        {
                            let name = block["name"].as_str().unwrap_or_default();
                            if self.native_names.contains(name) {
                                if let Some(tool) =
                                    self.native
                                        .start(id, name, &block["input"], &self.session.cwd)
                                {
                                    if name == "Bash" {
                                        let command = block["input"]["command"].as_str();
                                        let event = CommandEvent::Started {
                                            id: id.into(),
                                            command: command.unwrap_or_default().into(),
                                            cwd: self.session.cwd.to_string_lossy().into(),
                                        };
                                        self.session
                                            .emit(turn.id, TurnEventKind::Command(event))
                                            .await?;
                                    }
                                    self.session
                                        .emit(
                                            turn.id,
                                            TurnEventKind::Activity(Activity::ToolStarted(tool)),
                                        )
                                        .await?;
                                }
                            }
                            turn.offered.insert(id.into(), block.clone());
                        }
                    }
                }
            }
            "result" => {
                turn.cancelled.store(true, Ordering::Relaxed);
                let outcome = if f["is_error"] == true || f["subtype"] != "success" {
                    let reason = f["terminal_reason"].as_str().unwrap_or("error");
                    failed(format!(
                        "Claude Code failed ({}). Check claude auth status or retry.",
                        presentation::label(reason, 80)
                    ))
                } else if !turn.accepted || self.authorized.is_empty() {
                    failed("Claude Code did not confirm this prompt and its Red tools")
                } else {
                    if turn.answer.is_empty() {
                        turn.answer = f["result"].as_str().unwrap_or_default().into();
                    }
                    TurnEnd::Completed(Completion::EndTurn)
                };
                if let Some(stop) = &mut turn.interrupt {
                    if !stop.confirmed {
                        stop.result = Some(outcome);
                        return Ok(());
                    }
                    self.end(TurnEnd::Stopped).await?;
                } else {
                    self.end(outcome).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn control(&mut self, f: &Value) -> Result<()> {
        let request = &f["request"];
        // A reused control ID must never let a late answer approve another request.
        if let Some(id) = f["request_id"].as_str() {
            self.native.cancel(id);
        }
        if request["subtype"] == "can_use_tool" {
            if let Some(turn) = self.turn.as_mut().filter(|t| {
                t.accepted
                    && !self.authorized.is_empty()
                    && !t.cancelled.load(Ordering::Relaxed)
                    && f["parent_tool_use_id"].is_null()
                    && request["parent_tool_use_id"].is_null()
                    && f.get("session_id")
                        .is_none_or(|v| v == self.session.id.as_str())
                    && f.get("user_message_uuid")
                        .is_none_or(|v| v == &t.id.to_string())
            }) {
                let id = request["tool_use_id"].as_str().unwrap_or_default();
                if let Some(offer) = turn.offered.get(id) {
                    if self
                        .native
                        .ask(
                            f,
                            offer,
                            &self.session.cwd,
                            self.session.host.clone(),
                            self.session.id.to_string(),
                            turn.id,
                        )
                        .is_some()
                    {
                        return Ok(());
                    }
                }
            }
            return self.process.respond(f).await;
        }
        let rpc = &request["message"];
        if request["subtype"] != "mcp_message"
            || request["server_name"] != "red"
            || rpc["method"] != "tools/call"
        {
            return self.process.respond(f).await;
        }
        let Some(turn) = self.turn.as_mut().filter(|t| {
            t.accepted && !self.authorized.is_empty() && !t.cancelled.load(Ordering::Relaxed)
        }) else {
            return self.process.respond(f).await;
        };
        ensure!(
            self.process.child.try_wait()?.is_none(),
            "Claude exited before tool dispatch"
        );
        let params = &rpc["params"];
        let name = params["name"].as_str().unwrap_or_default();
        let id = params["_meta"]["claudecode/toolUseId"]
            .as_str()
            .unwrap_or_default();
        let Some(offered) = turn.offered.remove(id) else {
            return self.process.respond(f).await;
        };
        if !self.authorized.contains(name)
            || id.is_empty()
            || offered["name"] != format!("mcp__red__{name}")
            || offered["input"] != params["arguments"]
            || !params["arguments"].is_object()
            || rpc["id"].is_null()
            || self.calls.len() >= 32
        {
            return self.process.respond(f).await;
        }
        let request = f["request_id"]
            .as_str()
            .context("Missing tool request ID")?
            .to_owned();
        let cancelled = Arc::clone(&turn.cancelled);
        let turn = turn.id;
        let session = self.session.id.clone();
        let host = Mutex::new(self.session.host.clone());
        let cwd = self.session.cwd.clone();
        let allow_sensitive_paths = self.session.launch.allow_sensitive_paths;
        let arguments = params["arguments"].clone();
        let approved = self.approved.clone();
        let policy = CommandPolicy {
            agent: "Claude Code",
            rules: Arc::clone(&self.rules),
            asks: true,
        };
        let mut activity = presentation::started(id, name, &arguments, &cwd);
        self.session
            .emit(
                turn,
                TurnEventKind::Activity(Activity::ToolStarted(activity.clone())),
            )
            .await?;
        let name = name.to_owned();
        let rpc = rpc["id"].clone();
        self.calls.spawn(async move {
            let started = Instant::now();
            let context = ToolContext {
                session_id: session.as_str(),
                turn: Some(turn),
                cancelled: Arc::clone(&cancelled),
                cwd,
                allow_sensitive_paths,
            };
            let labels = tool_error::context(&arguments);
            let is_terminal = crate::agent_tools::terminal::is_tool(&name);
            let call = async {
                if is_terminal {
                    let policy = std::future::ready(policy);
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
                    activity.status = ToolStatus::Completed;
                    activity.detail = format!("{} ms", started.elapsed().as_millis());
                    presentation::edit_outcome(&mut activity, &value);
                    if is_terminal {
                        presentation::terminal_outcome(&mut activity, &value);
                    }
                    Ok(text)
                });
            // A command that failed is a result, unlike an edit that was not made.
            let is_error =
                result.is_err() || !is_terminal && activity.status != ToolStatus::Completed;
            let text = match result {
                Ok(value) => value,
                Err(error) => {
                    activity.status = if cancelled.load(Ordering::Relaxed) {
                        ToolStatus::Cancelled
                    } else {
                        ToolStatus::Failed
                    };
                    activity.detail = presentation::label(&error.to_string(), 2048);
                    tool_error::encode(&name, &labels, activity.detail.clone())
                }
            };
            let result = json!({"content":[{"type":"text","text":text}],"isError":is_error});
            ToolReply {
                request,
                rpc,
                turn,
                activity,
                result,
            }
        });
        Ok(())
    }
}
