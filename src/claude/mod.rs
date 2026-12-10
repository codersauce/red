//! A restricted Claude Code process per full conversation. Inline assist and
//! commit generation retain their separate Codex worker and failure scope.

mod history;
pub(crate) mod launch;
mod native;
mod session;
#[cfg(all(test, unix))]
mod tests;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
};
use tokio::{
    sync::{mpsc, OnceCell},
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use uuid::Uuid;

use crate::{
    agent_backend::{
        backend::{AgentBackend, AgentError, CommitMessages, InlineAssist, Missing},
        events::{
            Event, InlineEvent, Lost, LostScope, QueryKind, ReplyBody, SessionEvent, TurnEvent,
            TurnEventKind,
        },
        ids::{BackendKind, Continuity, ContractStamp, QueryId, SavedSession, SessionId, TurnId},
        types::{ModelResult, ModelSelection, Prompt, SessionQuery},
    },
    agent_conversation::AGENT_TOOL_CONTRACT_VERSION,
    agent_tools::EditorToolHost,
    config::AgentConfig,
    preferences::WorkspaceMode,
};
use launch::{Catalog, Launch, SETUP_TIMEOUT};
use session::{Command, Session};

struct Worker {
    commands: mpsc::UnboundedSender<Command>,
    events: mpsc::Receiver<Event>,
    task: JoinHandle<()>,
    resume: bool,
    ready: bool,
    turn: Option<TurnId>,
    queries: HashSet<QueryId>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.task.abort()
    }
}

pub(crate) struct ClaudeBackend {
    launch: Launch,
    trusted_root: Option<PathBuf>,
    host: EditorToolHost,
    root: Option<PathBuf>,
    workers: HashMap<SessionId, Worker>,
    queries: JoinSet<Event>,
    catalog: Arc<OnceCell<Catalog>>,
    pending: VecDeque<Event>,
    auxiliary: Box<dyn AgentBackend>,
    inline: HashMap<String, Option<SessionId>>,
    inline_sessions: HashSet<SessionId>,
}

fn unavailable(reason: impl ToString) -> AgentError {
    AgentError::Unavailable(reason.to_string())
}

impl ClaudeBackend {
    pub fn new(
        config: &AgentConfig,
        host: EditorToolHost,
        auxiliary: Box<dyn AgentBackend>,
    ) -> Self {
        Self {
            trusted_root: None,
            launch: Launch {
                mode: if config.native_claude {
                    WorkspaceMode::Provider
                } else {
                    WorkspaceMode::EditorOnly
                },
                ..Launch::new(
                    config.claude_command.as_deref(),
                    config.allow_sensitive_paths,
                )
            },
            host,
            auxiliary,
            root: None,
            workers: HashMap::new(),
            queries: JoinSet::new(),
            catalog: Arc::new(OnceCell::new()),
            pending: VecDeque::new(),
            inline: HashMap::new(),
            inline_sessions: HashSet::new(),
        }
    }

    fn start_session(
        &mut self,
        cwd: &Path,
        id: SessionId,
        resume: bool,
        model: Option<ModelSelection>,
    ) -> Result<(), AgentError> {
        // Model discovery can initialize the backend before workspace trust.
        // Bind the worker to the physical directory the user actually approved.
        let workspace = cwd.canonicalize().map_err(unavailable)?;
        if self.launch.mode != WorkspaceMode::EditorOnly
            && self.trusted_root.as_ref() != Some(&workspace)
        {
            return Err(unavailable("Claude requires trust for this workspace"));
        }
        self.ensure(cwd)?;
        if self.workers.contains_key(&id) {
            return Err(unavailable("Claude conversation is already open"));
        }
        let (commands, input) = mpsc::unbounded_channel();
        let (tx, events) = mpsc::channel(64);
        let session = Session {
            launch: self.launch.clone(),
            cwd: workspace,
            id: id.clone(),
            host: self.host.clone(),
            events: tx.clone(),
        };
        let scope = LostScope::Session(id.clone());
        let task = tokio::spawn(async move {
            if let Err(error) = session.run(resume, model, input).await {
                let _ = tx
                    .send(Event::Lost(Lost {
                        scope,
                        message: error.to_string(),
                        had_sessions: true,
                    }))
                    .await;
            }
        });
        self.workers.insert(
            id,
            Worker {
                commands,
                events,
                task,
                resume,
                ready: false,
                turn: None,
                queries: HashSet::new(),
            },
        );
        Ok(())
    }

    fn worker(&mut self, id: &SessionId) -> Result<&mut Worker, AgentError> {
        self.workers
            .get_mut(id)
            .filter(|w| w.ready)
            .ok_or_else(|| unavailable("This Claude conversation is not connected"))
    }

    fn query(
        &mut self,
        id: QueryId,
        kind: QueryKind,
        f: impl Future<Output = anyhow::Result<ReplyBody>> + Send + 'static,
    ) {
        self.queries.spawn(async move {
            let result = match timeout(SETUP_TIMEOUT, f).await {
                Ok(result) => result.map_err(|e| e.to_string()),
                Err(_) => Err("Claude Code query timed out".into()),
            };
            Event::Reply { id, kind, result }
        });
    }

    fn model_query(&mut self, id: QueryId, kind: QueryKind) -> Result<(), AgentError> {
        let cwd = self
            .root
            .clone()
            .ok_or_else(|| unavailable("No Claude workspace is active"))?;
        let launch = self.launch.clone();
        let cell = self.catalog.clone();
        self.query(id, kind, async move {
            // Both initial picker queries share a short-lived process. No
            // user message is sent and nothing is added to Claude's history.
            let catalog = cell
                .get_or_try_init(|| async {
                    let mut process = launch.start(&cwd, None, None).await?;
                    process.initialize().await
                })
                .await?;
            let result = if kind == QueryKind::DefaultModel {
                ModelResult::Default(catalog.info.clone())
            } else {
                ModelResult::Catalog(catalog.models.clone())
            };
            Ok(ReplyBody::Model(result))
        });
        Ok(())
    }

    fn remove(&mut self, id: &SessionId, message: &str) -> Option<Worker> {
        let mut worker = self.workers.remove(id)?;
        for query in worker.queries.drain() {
            self.pending.push_back(Event::Reply {
                id: query,
                kind: QueryKind::SetModel,
                result: Err(message.into()),
            });
        }
        Some(worker)
    }

    fn poll_session(&mut self) -> Option<Event> {
        for (id, worker) in &mut self.workers {
            let event = match worker.events.try_recv() {
                Ok(event) => event,
                Err(mpsc::error::TryRecvError::Empty) => continue,
                Err(mpsc::error::TryRecvError::Disconnected) => Event::Lost(Lost {
                    scope: LostScope::Session(id.clone()),
                    message: "Claude worker exited".into(),
                    had_sessions: true,
                }),
            };
            match &event {
                Event::Session(SessionEvent::Created { .. } | SessionEvent::Restored { .. }) => {
                    worker.ready = true
                }
                Event::Reply { id, .. } => {
                    worker.queries.remove(id);
                }
                Event::Turn(turn) if matches!(turn.kind, TurnEventKind::End(_)) => {
                    worker.turn = None
                }
                Event::Lost(lost) => {
                    let id = id.clone();
                    let worker = self.remove(&id, &lost.message)?;
                    if !worker.ready {
                        let message = lost.message.clone();
                        return Some(Event::Session(if worker.resume {
                            SessionEvent::RestoreFailed {
                                requested: id,
                                message,
                            }
                        } else {
                            SessionEvent::CreateFailed { message }
                        }));
                    }
                }
                _ => {}
            }
            return Some(event);
        }
        None
    }

    /// A Codex crash may fail its own requests, never a live Claude turn.
    fn service_auxiliary(&mut self) {
        while let Some(event) = self.auxiliary.poll() {
            match &event {
                Event::Inline(InlineEvent::SessionCreated { request, session }) => {
                    self.inline_sessions.insert(session.clone());
                    self.inline.insert(request.clone(), Some(session.clone()));
                }
                Event::Inline(
                    InlineEvent::Result { request, .. }
                    | InlineEvent::Failed {
                        request: Some(request),
                        ..
                    },
                ) => {
                    self.inline.remove(request);
                }
                Event::Inline(_) | Event::Reply { .. } => {}
                Event::Lost(lost) => {
                    self.inline_sessions.clear();
                    for (request, session) in self.inline.drain() {
                        self.pending.push_back(Event::Inline(InlineEvent::Failed {
                            request: Some(request),
                            session,
                            message: lost.message.clone(),
                        }));
                    }
                    continue;
                }
                _ => continue,
            }
            self.pending.push_back(event);
            if !self.auxiliary.has_ended() {
                break;
            }
        }
    }
}

impl AgentBackend for ClaudeBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Claude
    }
    fn set_claude_mode(&mut self, root: &Path, mode: WorkspaceMode) {
        if self.launch.mode != WorkspaceMode::EditorOnly {
            self.trusted_root = Some(root.to_path_buf());
            self.launch.mode = mode;
        }
    }
    fn contract(&self) -> ContractStamp {
        ContractStamp::new(if self.launch.mode != WorkspaceMode::EditorOnly {
            crate::agent_conversation::NATIVE_CLAUDE_CONTRACT
        } else {
            AGENT_TOOL_CONTRACT_VERSION
        })
    }
    fn continuity(&self, saved: &SavedSession) -> Continuity {
        if saved.backend != self.kind()
            || saved.contract.is_some_and(|stamp| stamp != self.contract())
        {
            return Continuity::Foreign;
        }
        // The SDK re-registers the current catalog on every launch.
        Continuity::Rejoin
    }
    fn is_running(&self) -> bool {
        self.root.is_some()
    }
    fn is_connected(&self, session: &SessionId) -> bool {
        self.workers.get(session).is_some_and(|worker| worker.ready)
    }
    fn has_pending_events(&self) -> bool {
        !self.pending.is_empty()
            || self
                .workers
                .values()
                .any(|w| !w.events.is_empty() || w.task.is_finished())
            || self.auxiliary.has_pending_events()
    }
    fn has_ended(&self) -> bool {
        false
    } // Worker losses are scoped to a single session.
    fn ensure(&mut self, root: &Path) -> Result<(), AgentError> {
        let root = root.canonicalize().map_err(unavailable)?;
        if self.root.as_ref().is_some_and(|current| *current != root) {
            return Err(unavailable(
                "Claude session root differs from the active workspace",
            ));
        }
        self.root = Some(root);
        Ok(())
    }
    fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }
    fn new_session(&mut self, cwd: &Path, model: Option<ModelSelection>) -> Result<(), AgentError> {
        self.start_session(
            cwd,
            SessionId::from_raw(Uuid::new_v4().to_string()),
            false,
            model,
        )
    }
    fn restore(&mut self, cwd: &Path, saved: &SavedSession) -> Result<(), AgentError> {
        if self.continuity(saved) != Continuity::Rejoin
            || !history::valid_id(saved.session.as_str())
        {
            return Err(unavailable("Claude Code cannot resume this conversation"));
        }
        self.start_session(cwd, saved.session.clone(), true, saved.model.clone())
    }
    fn prompt(
        &mut self,
        session: &SessionId,
        turn: TurnId,
        prompt: Prompt,
    ) -> Result<(), AgentError> {
        let worker = self.worker(session)?;
        if worker.turn.is_some() {
            return Err(unavailable(
                "Claude Code is still finishing the previous turn",
            ));
        }
        worker
            .commands
            .send(Command::Prompt(turn, prompt))
            .map_err(|_| unavailable("Claude Code exited before receiving the prompt"))?;
        worker.turn = Some(turn);
        Ok(())
    }
    fn stop(&mut self, session: &SessionId, turn: TurnId) -> Result<(), AgentError> {
        let worker = self.worker(session)?;
        if worker.turn == Some(turn) {
            worker
                .commands
                .send(Command::Interrupt(turn))
                .map_err(|_| unavailable("Claude Code disconnected"))?;
        }
        Ok(())
    }
    fn close(&mut self, session: &SessionId) -> Result<(), AgentError> {
        if let Some(worker) = self.remove(session, "Claude conversation closed") {
            if let Some(turn) = worker.turn {
                self.pending.push_back(Event::Turn(TurnEvent {
                    session: session.clone(),
                    turn,
                    kind: TurnEventKind::StopRequested,
                }));
            }
        } else if self.inline_sessions.remove(session) {
            self.inline.retain(|_, id| id.as_ref() != Some(session));
            self.auxiliary.close(session).map_err(unavailable)?;
        }
        Ok(())
    }
    fn default_model(&mut self, id: QueryId, cwd: &Path) -> Result<(), AgentError> {
        self.ensure(cwd)?;
        self.model_query(id, QueryKind::DefaultModel)
    }
    fn list_models(&mut self, id: QueryId) -> Result<(), AgentError> {
        self.model_query(id, QueryKind::ListModels)
    }
    fn set_model(
        &mut self,
        id: QueryId,
        session: &SessionId,
        selection: ModelSelection,
    ) -> Result<(), AgentError> {
        let worker = self.worker(session)?;
        worker
            .commands
            .send(Command::Model(id, selection))
            .map_err(|_| unavailable("Claude Code disconnected"))?;
        worker.queries.insert(id);
        Ok(())
    }
    fn list_sessions(&mut self, id: QueryId, mut query: SessionQuery) -> Result<(), AgentError> {
        self.ensure(&query.cwd)?;
        query.cwd = self.root.clone().unwrap();
        let entrypoint = self.launch.entrypoint();
        let config = self
            .launch
            .config_dir
            .clone()
            .ok_or_else(|| unavailable("Claude settings directory is unavailable"))?;
        self.query(id, QueryKind::ListSessions, async move {
            Ok(ReplyBody::Sessions(
                tokio::task::spawn_blocking(move || history::sessions(&config, query, entrypoint))
                    .await??,
            ))
        });
        Ok(())
    }
    fn preview_session(
        &mut self,
        id: QueryId,
        cwd: &Path,
        session: &SessionId,
    ) -> Result<(), AgentError> {
        self.ensure(cwd)?;
        let cwd = self.root.clone().unwrap();
        let entrypoint = self.launch.entrypoint();
        let config = self
            .launch
            .config_dir
            .clone()
            .ok_or_else(|| unavailable("Claude settings directory is unavailable"))?;
        let session = session.to_string();
        self.query(id, QueryKind::PreviewSession, async move {
            tokio::task::spawn_blocking(move || {
                let history = history::read(&config, &cwd, &session, entrypoint)?;
                Ok(ReplyBody::Preview(history::preview(&session, &history)))
            })
            .await?
        });
        Ok(())
    }
    fn poll(&mut self) -> Option<Event> {
        self.service_auxiliary();
        if let Some(event) = self.pending.pop_front() {
            return Some(event);
        }
        if let Some(Ok(reply)) = self.queries.try_join_next() {
            return Some(reply);
        }
        self.poll_session()
    }
    fn shutdown(&mut self) {
        self.workers.clear();
        self.queries = JoinSet::new();
        self.catalog = Arc::new(OnceCell::new());
        self.pending.clear();
        self.root = None;
        self.inline.clear();
        self.inline_sessions.clear();
        self.auxiliary.shutdown();
    }
    fn detach_for_exit(&mut self) -> Option<Pin<Box<dyn Future<Output = ()> + Send>>> {
        let auxiliary = self.auxiliary.detach_for_exit();
        self.shutdown();
        auxiliary
    }
    fn inline_assist(&mut self) -> Result<&mut dyn InlineAssist, Missing> {
        Ok(self)
    }
    fn commit_messages(&mut self) -> Result<&mut dyn CommitMessages, Missing> {
        Ok(self)
    }
}

impl InlineAssist for ClaudeBackend {
    fn start(
        &mut self,
        request: String,
        cwd: &Path,
        prompt: String,
        context: String,
    ) -> Result<(), AgentError> {
        self.service_auxiliary();
        self.auxiliary
            .inline_assist()?
            .start(request.clone(), cwd, prompt, context)
            .map_err(|e| unavailable(format!("Inline assist requires Codex. {e}")))?;
        self.inline.insert(request, None);
        Ok(())
    }
    fn followup(
        &mut self,
        request: String,
        session: &SessionId,
        prompt: String,
        context: String,
    ) -> Result<(), AgentError> {
        self.service_auxiliary();
        if !self.inline_sessions.contains(session) {
            return Err(unavailable(
                "The Codex inline session ended. Retry to start a fresh inline request.",
            ));
        }
        self.auxiliary
            .inline_assist()?
            .followup(request.clone(), session, prompt, context)
            .map_err(unavailable)?;
        self.inline.insert(request, Some(session.clone()));
        Ok(())
    }
}

impl CommitMessages for ClaudeBackend {
    fn generate(&mut self, id: QueryId, cwd: &Path, prompt: String) -> Result<(), AgentError> {
        self.service_auxiliary();
        self.auxiliary
            .commit_messages()?
            .generate(id, cwd, prompt)
            .map_err(|e| unavailable(format!("Commit message generation requires Codex. {e}")))
    }
}
