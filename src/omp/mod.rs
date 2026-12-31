//! An oh-my-pi process per full conversation. Inline assist and
//! commit generation retain their separate Codex worker and failure scope.

mod approvals;
mod content;
mod history;
pub(crate) mod launch;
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
        types::{AgentProgram, ModelResult, ModelSelection, Prompt, SessionQuery, TerminalCommand},
    },
    agent_conversation::AGENT_TOOL_CONTRACT_VERSION,
    agent_tools::EditorToolHost,
    config::AgentConfig,
};
use launch::{catalog, Launch, SETUP_TIMEOUT};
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
        self.task.abort();
    }
}

pub(crate) struct OmpBackend {
    launch: Launch,
    host: EditorToolHost,
    root: Option<PathBuf>,
    workers: HashMap<SessionId, Worker>,
    queries: JoinSet<Event>,
    catalog: Arc<
        OnceCell<(
            crate::agent_backend::types::ModelInfo,
            Vec<crate::agent_backend::types::ModelOption>,
        )>,
    >,
    pending: VecDeque<Event>,
    auxiliary: Box<dyn AgentBackend>,
    inline: HashMap<String, Option<SessionId>>,
    inline_sessions: HashSet<SessionId>,
}

fn unavailable(reason: impl ToString) -> AgentError {
    AgentError::Unavailable(reason.to_string())
}

impl OmpBackend {
    pub fn new(
        config: &AgentConfig,
        host: EditorToolHost,
        auxiliary: Box<dyn AgentBackend>,
    ) -> Self {
        Self {
            launch: Launch::new(config.omp_command.as_deref(), config.allow_sensitive_paths),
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
        let workspace = cwd.canonicalize().map_err(unavailable)?;
        self.ensure(cwd)?;
        if self.workers.contains_key(&id) {
            return Err(unavailable("oh-my-pi conversation is already open"));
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
                        message: format!("{error:#}"),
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
            .filter(|worker| worker.ready)
            .ok_or_else(|| unavailable("This oh-my-pi conversation is not connected"))
    }

    fn query(
        &mut self,
        id: QueryId,
        kind: QueryKind,
        f: impl Future<Output = anyhow::Result<ReplyBody>> + Send + 'static,
    ) {
        self.queries.spawn(async move {
            let result = match timeout(SETUP_TIMEOUT, f).await {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(_) => Err("oh-my-pi query timed out".into()),
            };
            Event::Reply { id, kind, result }
        });
    }

    fn model_query(&mut self, id: QueryId, kind: QueryKind) -> Result<(), AgentError> {
        let cwd = self
            .root
            .clone()
            .ok_or_else(|| unavailable("No oh-my-pi workspace is active"))?;
        let launch = self.launch.clone();
        let cell = self.catalog.clone();
        self.query(id, kind, async move {
            let catalog = cell
                .get_or_try_init(|| async {
                    let mut process = launch.start(&cwd, None, None).await?;
                    catalog(&mut process).await
                })
                .await?;
            let result = if kind == QueryKind::DefaultModel {
                ModelResult::Default(catalog.0.clone())
            } else {
                ModelResult::Catalog(catalog.1.clone())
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
                    message: "oh-my-pi worker exited".into(),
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

impl AgentBackend for OmpBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Omp
    }
    fn contract(&self) -> ContractStamp {
        ContractStamp::new(AGENT_TOOL_CONTRACT_VERSION)
    }
    fn continuity(&self, saved: &SavedSession) -> Continuity {
        if saved.backend != self.kind()
            || saved.contract.is_some_and(|stamp| stamp != self.contract())
        {
            return Continuity::Foreign;
        }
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
                .any(|worker| !worker.events.is_empty() || worker.task.is_finished())
            || self.auxiliary.has_pending_events()
    }
    fn has_ended(&self) -> bool {
        false
    }
    fn ensure(&mut self, root: &Path) -> Result<(), AgentError> {
        let root = root.canonicalize().map_err(unavailable)?;
        if self.root.as_ref().is_some_and(|current| *current != root) {
            return Err(unavailable(
                "oh-my-pi session root differs from the active workspace",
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
            return Err(unavailable("oh-my-pi cannot resume this conversation"));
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
            return Err(unavailable("oh-my-pi is still finishing the previous turn"));
        }
        worker
            .commands
            .send(Command::Prompt(turn, prompt))
            .map_err(|_| unavailable("oh-my-pi exited before receiving the prompt"))?;
        worker.turn = Some(turn);
        Ok(())
    }
    fn run_in_terminal(
        &mut self,
        session: &SessionId,
        _: TerminalCommand,
    ) -> Result<AgentProgram, AgentError> {
        self.worker(session)?;
        Ok(AgentProgram::RunByRed)
    }
    fn stop(&mut self, session: &SessionId, turn: TurnId) -> Result<(), AgentError> {
        let worker = self.worker(session)?;
        if worker.turn == Some(turn) {
            worker
                .commands
                .send(Command::Interrupt(turn))
                .map_err(|_| unavailable("oh-my-pi disconnected"))?;
        }
        Ok(())
    }
    fn close(&mut self, session: &SessionId) -> Result<(), AgentError> {
        if let Some(worker) = self.remove(session, "oh-my-pi conversation closed") {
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
            .map_err(|_| unavailable("oh-my-pi disconnected"))?;
        worker.queries.insert(id);
        Ok(())
    }
    fn list_sessions(&mut self, id: QueryId, mut query: SessionQuery) -> Result<(), AgentError> {
        self.ensure(&query.cwd)?;
        query.cwd = self.root.clone().unwrap();
        let root = self
            .launch
            .session_dir
            .clone()
            .ok_or_else(|| unavailable("oh-my-pi session directory is unavailable"))?;
        self.query(id, QueryKind::ListSessions, async move {
            Ok(ReplyBody::Sessions(
                tokio::task::spawn_blocking(move || history::sessions(&root, query)).await??,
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
        let root = self
            .launch
            .session_dir
            .clone()
            .ok_or_else(|| unavailable("oh-my-pi session directory is unavailable"))?;
        let session = session.to_string();
        self.query(id, QueryKind::PreviewSession, async move {
            tokio::task::spawn_blocking(move || {
                let history = history::read(&root, &cwd, &session)?;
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

impl InlineAssist for OmpBackend {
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
            .map_err(|error| unavailable(format!("Inline assist requires Codex. {error}")))?;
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

impl CommitMessages for OmpBackend {
    fn generate(&mut self, id: QueryId, cwd: &Path, prompt: String) -> Result<(), AgentError> {
        self.service_auxiliary();
        self.auxiliary
            .commit_messages()?
            .generate(id, cwd, prompt)
            .map_err(|error| {
                unavailable(format!("Commit message generation requires Codex. {error}"))
            })
    }
}
