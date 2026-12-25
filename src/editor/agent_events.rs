//! Editor handling of backend events: replies, inline events, session and turn events.

use super::agent_payloads::{conversation_payload, session_event_payload, turn_event_payload};
use super::*;
use crate::agent_backend::{
    events::{
        unexplained_loss, Completion, Delivery, Event, Failure, FailureCause, InlineEvent, Lost,
        LostScope, QueryKind, ReplyBody, SessionEvent, TurnEnd, TurnEvent, TurnEventKind,
    },
    ids::{BackendKind, QueryId, SessionId},
};

/// How a command that found the agent's worker ended reports the loss.
pub(super) struct LossSite {
    /// Said in place of the agent's own reason when it gave none.
    pub fallback: String,
    pub notice: LossNotice,
}

/// What the plugin hears about a loss a command found.
pub(super) enum LossNotice {
    /// Nothing: the call goes on to start a fresh agent.
    Silent,
    /// A prompt that never reached the agent comes back, so it can be retried.
    Prompt { session_id: String, prompt: String },
    /// A new session that was never created. `only_with_conversations` keeps
    /// the news from a worker that only ever answered queries.
    NewSession { only_with_conversations: bool },
    /// A saved session that could not be brought back.
    Restore { session_id: String },
}

/// The agent's own reason for a loss, or `fallback` when it gave none.
fn loss_reason(kind: BackendKind, reason: String, fallback: &str) -> String {
    if reason == unexplained_loss(kind) {
        fallback.to_string()
    } else {
        reason
    }
}

impl Editor {
    /// Applies one backend event to the editor and forwards it to plugins.
    pub(super) async fn handle_agent_event(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
        event: Event,
    ) -> anyhow::Result<()> {
        match event {
            Event::Reply { id, kind, result } => self.agent_reply(runtime, id, kind, result).await,
            Event::Inline(event) => self.handle_agent_inline_event(buffer, runtime, event).await,
            Event::Session(event) => self.handle_agent_session_event(runtime, event).await,
            Event::Turn(event) => self.handle_agent_turn_event(buffer, runtime, event).await,
            Event::Lost(lost) => self.handle_agent_loss(buffer, runtime, lost).await,
        }
    }

    /// Resolves the plugin callback a query was opened for.
    async fn agent_reply(
        &mut self,
        runtime: &mut Runtime,
        id: QueryId,
        kind: QueryKind,
        result: Result<ReplyBody, String>,
    ) -> anyhow::Result<()> {
        let payload = match result {
            Ok(ReplyBody::Model(model)) => CallbackKind::Model.payload(Ok(model)),
            Ok(ReplyBody::Sessions(page)) => CallbackKind::SessionList.payload(Ok(page)),
            Ok(ReplyBody::Preview(preview)) => CallbackKind::SessionPreview.payload(Ok(preview)),
            Ok(ReplyBody::CommitMessage(message)) => json!({"message":message, "error":""}),
            Err(error) => match kind {
                QueryKind::DefaultModel | QueryKind::ListModels | QueryKind::SetModel => {
                    CallbackKind::Model
                }
                QueryKind::ListSessions => CallbackKind::SessionList,
                QueryKind::PreviewSession => CallbackKind::SessionPreview,
                QueryKind::CommitMessage => CallbackKind::CommitMessage,
            }
            .failure(error),
        };
        self.resolve_agent_callback(runtime, RequestId::from_raw(id.0), payload)
            .await
    }

    async fn handle_agent_inline_event(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
        event: InlineEvent,
    ) -> anyhow::Result<()> {
        match event {
            InlineEvent::ContextRead {
                request,
                description,
            } => self.agent_inline_context_read(request, description),
            InlineEvent::AnswerDelta { request, text } => {
                self.agent_inline_answer_delta(request, text);
            }
            InlineEvent::SessionCreated { request, session } => {
                self.agent_inline_session_created(request, session.to_string());
            }
            InlineEvent::Result {
                request,
                session,
                result,
            } => {
                return self
                    .agent_inline_result(buffer, runtime, request, session.to_string(), result)
                    .await;
            }
            InlineEvent::Failed {
                request,
                session,
                message,
            } => {
                return self.agent_inline_failed(
                    buffer,
                    request,
                    session.map(|session| session.to_string()),
                    message,
                );
            }
        }
        Ok(())
    }

    async fn handle_agent_session_event(
        &mut self,
        runtime: &mut Runtime,
        event: SessionEvent,
    ) -> anyhow::Result<()> {
        match &event {
            SessionEvent::ModelChanged { session, model } => {
                self.agent_manager
                    .set_conversation_model(session.as_str(), model.clone());
            }
            SessionEvent::Created { session } => {
                self.agent_manager.take_next_model();
                let root = self
                    .agent_manager
                    .root()
                    .map(Path::to_path_buf)
                    .unwrap_or_default();
                self.agent_manager
                    .begin_conversation(session.as_str(), &root);
            }
            SessionEvent::Restored { session, history } => {
                return self
                    .agent_session_restored(runtime, session.as_str(), history)
                    .await;
            }
            // A session error has no turn. Leave a newer active turn alone.
            SessionEvent::Failed { session, .. } => {
                if self.agent_manager.is_session_busy(session.as_str()) {
                    return Ok(());
                }
            }
            SessionEvent::CreateFailed { .. }
            | SessionEvent::RestoreFailed { .. }
            | SessionEvent::ModelRerouted { .. } => {}
        }
        if let Some((name, payload)) = session_event_payload(&event) {
            self.notify_agent(runtime, name, payload).await?;
        }
        Ok(())
    }

    fn agent_inline_context_read(&mut self, request_id: String, description: String) {
        if let Some(turn) = self.inline_history.turn_mut(&request_id) {
            if turn.context_reads.len() < 12 && !turn.context_reads.contains(&description) {
                turn.context_reads.push(description);
            }
        }
        self.mark_inline_history_dirty();
    }

    fn agent_inline_answer_delta(&mut self, request_id: String, text: String) {
        self.inline_history.append_answer(&request_id, &text);
        self.mark_inline_history_dirty();
    }

    fn agent_inline_session_created(&mut self, request_id: String, session_id: String) {
        let pending = self
            .inline_history
            .turn(&request_id)
            .is_some_and(|turn| turn.state == InlineTurnState::Pending);
        if let Some(assist) = self
            .inline_request_session_mut(&request_id)
            .filter(|_| pending)
        {
            assist.session_id = Some(session_id.clone());
            if let Some(turn) = self.inline_history.turn_mut(&request_id) {
                turn.session_id = Some(session_id);
            }
        } else {
            self.agent_manager.close_session(session_id);
        }
    }

    async fn agent_inline_result(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
        request_id: String,
        session_id: String,
        result: InlineAssistResult,
    ) -> anyhow::Result<()> {
        // A duplicate or late provider event must never apply a
        // result after its request has already finished.
        if !self
            .inline_history
            .turn(&request_id)
            .is_some_and(|turn| turn.state == InlineTurnState::Pending)
        {
            return Ok(());
        }
        let foreground = self
            .inline_assist
            .as_ref()
            .is_some_and(|assist| assist.request_id.as_deref() == Some(&request_id))
            && self
                .current_dialog
                .as_ref()
                .and_then(|dialog| dialog.inline_assist_state())
                .is_some();
        let changes_text = self
            .inline_history
            .turn(&request_id)
            .is_some_and(|turn| result.changes_text(&turn.before));
        if foreground
            && changes_text
            && result.expanded_scope.is_none()
            && self.config.agent.auto_apply_inline_edits
            && self
                .apply_inline_result(&request_id, &session_id, &result, buffer, runtime)
                .await
                .is_ok()
        {
            return Ok(());
        }
        if result.expanded_scope.is_some() || changes_text {
            self.stage_background_inline_result(&request_id, &session_id, result);
            if foreground {
                if let Some(scope) = self
                    .inline_assist
                    .as_ref()
                    .map(|assist| assist.scope.clone())
                {
                    self.current_dialog = Some(Box::new(
                        self.inline_assist_popup(scope, self.inline_assist_result_state()),
                    ));
                }
            }
            self.render(buffer)?;
            return Ok(());
        }
        if !foreground {
            if self
                .inline_assist
                .as_ref()
                .is_some_and(|assist| assist.request_id.as_deref() == Some(&request_id))
            {
                self.park_inline_assist();
            }
            self.stage_background_inline_result(&request_id, &session_id, result);
            self.render(buffer)?;
            return Ok(());
        }
        if let Err(error) = self
            .apply_inline_result(&request_id, &session_id, &result, buffer, runtime)
            .await
        {
            if let Some(turn) = self.inline_history.turn_mut(&request_id).filter(|turn| {
                matches!(
                    turn.state,
                    InlineTurnState::Pending | InlineTurnState::Ready
                )
            }) {
                turn.result = Some(result);
                turn.session_id = Some(session_id);
            }
            self.inline_history.finish(
                &request_id,
                InlineTurnState::Rejected,
                Some(error.to_string()),
            );
            self.sync_inline_activity();
            if let Some(scope) = self.inline_assist.as_ref().and_then(|assist| {
                (assist.request_id.as_deref() == Some(request_id.as_str()))
                    .then(|| assist.scope.clone())
            }) {
                self.current_dialog = Some(Box::new(self.inline_assist_popup(
                    scope,
                    InlineAssistPopupState::Failed(error.to_string()),
                )));
                self.render(buffer)?;
            }
        }
        Ok(())
    }

    fn agent_inline_failed(
        &mut self,
        buffer: &mut RenderBuffer,
        request_id: Option<String>,
        session_id: Option<String>,
        message: String,
    ) -> anyhow::Result<()> {
        let request_id = request_id.or_else(|| {
            session_id
                .as_deref()
                .and_then(|provider| self.inline_request_for_provider(provider))
        });
        if !request_id
            .as_deref()
            .and_then(|request| self.inline_history.turn(request))
            .is_some_and(|turn| turn.state == InlineTurnState::Pending)
        {
            return Ok(());
        }
        let scope = self.inline_assist.as_ref().and_then(|assist| {
            (assist.request_id == request_id
                && self
                    .current_dialog
                    .as_ref()
                    .and_then(|dialog| dialog.inline_assist_state())
                    .is_some())
            .then(|| assist.scope.clone())
        });
        if let Some(request) = request_id {
            self.record_inline_failure(&request, &message);
        }
        if let Some(scope) = scope {
            self.current_dialog = Some(Box::new(
                self.inline_assist_popup(scope, InlineAssistPopupState::Failed(message)),
            ));
            self.render(buffer)?;
        } else {
            self.render(buffer)?;
        }
        Ok(())
    }

    async fn agent_session_restored(
        &mut self,
        runtime: &mut Runtime,
        session_id: &str,
        thread: &crate::agent_backend::types::RestoredHistory,
    ) -> anyhow::Result<()> {
        if self.agent_manager.take_forgotten_conversation(session_id) {
            self.agent_manager.close_session(session_id);
            return Ok(());
        }
        let root = self
            .agent_manager
            .root()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let mut shown = thread.clone();
        self.adopt_images(&mut shown);
        let conversation = self
            .agent_manager
            .reconcile_conversation(session_id, &root, &shown)
            .cloned();
        if let Some(conversation) = conversation {
            self.agent_pane.check_delivery(session_id, thread);
            self.restore_agent_annotations();
            self.notify_agent(
                runtime,
                "agent:session_restored",
                conversation_payload(conversation)?,
            )
            .await?;
        }
        Ok(())
    }

    async fn handle_agent_turn_event(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
        event: TurnEvent,
    ) -> anyhow::Result<()> {
        let session_id = event.session.as_str();
        if self
            .agent_manager
            .live_turn(session_id)
            .is_some_and(|turn| turn != event.turn)
        {
            return Ok(());
        }
        match &event.kind {
            // The ledger includes acceptance in the terminal event on loss.
            TurnEventKind::Accepted => return Ok(()),
            // Lost may arrive in a later event batch. Revoke tools now but
            // keep the session busy until Lost returns its queued prompts.
            TurnEventKind::End(TurnEnd::Failed(Failure {
                cause: FailureCause::BackendLost,
                delivery,
                ..
            })) => {
                if *delivery == Delivery::Unconfirmed
                    && self.agent_manager.agents().kind() == BackendKind::Claude
                {
                    self.agent_pane
                        .unconfirmed_loss(session_id, &event.turn.to_string());
                }
                self.agent_manager.begin_stopping(session_id);
                return Ok(());
            }
            TurnEventKind::Delta(text) if self.agent_manager.is_session_active(session_id) => {
                self.agent_manager.record_agent_delta(session_id, text);
            }
            TurnEventKind::MessageDone(text)
                if self.agent_manager.is_session_active(session_id) =>
            {
                self.agent_manager.complete_agent_message(session_id, text);
            }
            _ => {}
        }
        if let TurnEventKind::End(end) = &event.kind {
            use crate::inline_history::InlineAgentState;
            let (state, error) = match end {
                TurnEnd::Completed(Completion::EndTurn) => (InlineAgentState::Completed, None),
                TurnEnd::Stopped => (
                    InlineAgentState::Cancelled,
                    Some("Agent turn cancelled. Any completed writes remain applied."),
                ),
                TurnEnd::Completed(Completion::Other(reason)) => {
                    (InlineAgentState::Failed, Some(reason.as_str()))
                }
                TurnEnd::Failed(failure) => {
                    (InlineAgentState::Failed, Some(failure.message.as_str()))
                }
            };
            self.finish_inline_agent_outcome(session_id, state, error);
        }
        let ended_turn_id = match &event.kind {
            TurnEventKind::End(_) | TurnEventKind::StopRequested => {
                self.agent_manager.turn_id(session_id).map(str::to_string)
            }
            _ => None,
        };
        let mut next_prompt = None;
        match &event.kind {
            TurnEventKind::End(_) => {
                next_prompt = self
                    .agent_manager
                    .finish_turn(session_id)
                    .map(|prompt| (session_id.to_string(), prompt));
            }
            TurnEventKind::StopFailed { .. } => {
                self.agent_manager.interrupt_rejected(session_id);
            }
            _ => {}
        }
        if matches!(event.kind, TurnEventKind::End(_)) {
            self.end_agent_commands(session_id);
        }
        if matches!(
            event.kind,
            TurnEventKind::Delta(_)
                | TurnEventKind::MessageDone(_)
                | TurnEventKind::Activity(_)
                | TurnEventKind::Command(_)
        ) && !self.agent_manager.is_session_active(session_id)
        {
            return Ok(());
        }
        // Raw output stays in the editor. Plugins get the bounded activity instead.
        if let TurnEventKind::Command(command) = event.kind {
            self.agent_command_event(event.session.as_str(), command);
            return Ok(());
        }
        let turn_elapsed_ms = match &event.kind {
            TurnEventKind::End(TurnEnd::Completed(_) | TurnEnd::Stopped) => self
                .agent_manager
                .elapsed_turn_duration(session_id)
                .map(|elapsed| elapsed.as_millis() as u64),
            TurnEventKind::End(TurnEnd::Failed(_)) => {
                self.agent_manager.discard_turn(session_id);
                None
            }
            _ => None,
        };
        let Some((name, mut payload)) = turn_event_payload(&event) else {
            return Ok(());
        };
        if let (Some(elapsed_ms), Some(object)) = (turn_elapsed_ms, payload.as_object_mut()) {
            object.insert("elapsed_ms".to_string(), json!(elapsed_ms));
        }
        if let (Some(turn_id), Some(object)) = (ended_turn_id, payload.as_object_mut()) {
            object.insert("turn_id".to_string(), json!(turn_id));
        }
        self.notify_agent(runtime, name, payload).await?;
        if let Some((session_id, prompt)) = next_prompt {
            if self
                .dispatch_agent_prompt(runtime, session_id, prompt.text, prompt.context)
                .await?
            {
                self.render(buffer)?;
            }
        }
        Ok(())
    }

    /// The agent, or one of its sessions, ended without the editor asking. The
    /// backend already closed everything that was open in that scope.
    async fn handle_agent_loss(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
        lost: Lost,
    ) -> anyhow::Result<()> {
        match lost.scope {
            LostScope::Backend => {
                self.handle_agent_backend_loss(buffer, runtime, lost.message, lost.had_sessions)
                    .await
            }
            LostScope::Session(session) => {
                self.handle_agent_session_loss(runtime, &session, lost.message)
                    .await
            }
        }
    }

    async fn handle_agent_session_loss(
        &mut self,
        runtime: &mut Runtime,
        session: &SessionId,
        message: String,
    ) -> anyhow::Result<()> {
        let session_id = session.as_str();
        self.finish_inline_agent_outcome(
            session_id,
            crate::inline_history::InlineAgentState::Failed,
            Some(&message),
        );
        self.abandon_agent_edit_decision(Some(session_id), "the agent session stopped");
        let busy = self.agent_manager.is_session_busy(session_id);
        let prompts = self.agent_manager.end_session_turns(session_id);
        if !prompts.is_empty() {
            self.notify_agent(
                runtime,
                "agent:prompts_returned",
                json!({ "session_id": session_id, "prompts": prompts }),
            )
            .await?;
        }
        if let Some(conversation) = self
            .agent_manager
            .conversation()
            .filter(|c| c.thread_id == session_id && !c.items.is_empty())
            .cloned()
        {
            let mut payload = conversation_payload(conversation)?;
            let event = if busy {
                "agent:conversation_restore_pending"
            } else {
                // Reconnect idle conversations on demand. An unhealthy CLI
                // must not restart forever on its own.
                self.agent_pane.session_closed(session_id);
                payload["age"] = json!("earlier");
                "agent:conversation_resumable"
            };
            self.set_legacy_message(Some(message));
            return self.notify_agent(runtime, event, payload).await;
        }
        self.notify_agent(
            runtime,
            "agent:session_lost",
            json!({ "session_id": session_id, "message": message }),
        )
        .await
    }

    /// The agent's worker ended while the editor was reading events.
    async fn handle_agent_backend_loss(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
        message: String,
        had_sessions: bool,
    ) -> anyhow::Result<()> {
        let inline_scope = self
            .current_dialog
            .as_ref()
            .and_then(|dialog| dialog.inline_assist_state())
            .and_then(|_| {
                self.inline_assist
                    .as_ref()
                    .map(|assist| assist.scope.clone())
            });
        let unexplained = unexplained_loss(self.agent_manager.agents().kind());
        self.clear_lost_agent(runtime, &unexplained, &message)
            .await?;
        if let Some(scope) = inline_scope {
            if let Some(assist) = self.inline_assist.as_mut() {
                assist.session_id = None;
            }
            self.current_dialog = Some(Box::new(
                self.inline_assist_popup(scope, InlineAssistPopupState::Failed(message.clone())),
            ));
            self.render(buffer)?;
        }
        if let Some(conversation) = self.agent_manager.conversation_snapshot() {
            self.notify_agent(
                runtime,
                "agent:conversation_restore_pending",
                conversation_payload(conversation)?,
            )
            .await?;
            self.set_legacy_message(Some(format!(
                "{message}; restoring the persisted agent session"
            )));
        } else if had_sessions {
            self.notify_agent(runtime, "agent:session_lost", json!({ "message": message }))
                .await?;
        }
        Ok(())
    }

    /// Drops everything the editor tracked for an agent that is gone.
    /// `inline_reason` is what running inline outcomes are told; `message` is
    /// what running inline jobs are told.
    async fn clear_lost_agent(
        &mut self,
        runtime: &mut Runtime,
        inline_reason: &str,
        message: &str,
    ) -> anyhow::Result<()> {
        let name = self.agent_manager.agents().kind().worker();
        self.stop_inline_agent_outcomes(inline_reason);
        self.abandon_agent_edit_decision(None, &format!("the {name} stopped"));
        self.agent_manager.clear_active_sessions();
        // Prompts held behind a stopping turn were never sent; return them to the
        // pane instead of letting a dead agent swallow them.
        for (session_id, prompts) in self.agent_manager.take_all_queued_prompts() {
            self.notify_agent(
                runtime,
                "agent:prompts_returned",
                json!({ "session_id": session_id, "prompts": prompts }),
            )
            .await?;
        }
        self.agent_manager.clear_turns();
        self.agent_manager.clear_tool_requests();
        self.agent_manager.set_root(None);
        self.fail_running_inline_jobs(message);
        Ok(())
    }

    /// Reads out the loss of an agent whose worker already ended, so the call
    /// that found it reports it in its own words, the way the editor always
    /// has: whatever the worker still had buffered is dropped, queries it had
    /// not answered are answered with the reason, and `site` says what the
    /// plugin hears. `false` when the worker had not ended.
    pub(super) async fn settle_agent_loss(
        &mut self,
        runtime: &mut Runtime,
        site: LossSite,
    ) -> anyhow::Result<bool> {
        if !self.agent_manager.agents().has_ended() {
            return Ok(false);
        }
        let kind = self.agent_manager.agents().kind();
        while let Some(event) = self.agent_manager.agents_mut().poll() {
            match event {
                Event::Reply {
                    id,
                    kind: query,
                    result,
                } => {
                    let result = result.map_err(|reason| loss_reason(kind, reason, &site.fallback));
                    self.agent_reply(runtime, id, query, result).await?;
                }
                Event::Lost(Lost {
                    scope: LostScope::Backend,
                    message,
                    had_sessions,
                }) => {
                    let message = loss_reason(kind, message, &site.fallback);
                    self.clear_lost_agent(runtime, &site.fallback, &message)
                        .await?;
                    self.announce_site_loss(runtime, site.notice, message, had_sessions)
                        .await?;
                    return Ok(true);
                }
                Event::Lost(Lost {
                    scope: LostScope::Session(session),
                    message,
                    ..
                }) => {
                    self.handle_agent_session_loss(runtime, &session, message)
                        .await?;
                }
                dropped => crate::log!("Dropped {dropped:?} from an agent that had ended"),
            }
        }
        Ok(true)
    }

    async fn announce_site_loss(
        &mut self,
        runtime: &mut Runtime,
        notice: LossNotice,
        message: String,
        had_sessions: bool,
    ) -> anyhow::Result<()> {
        match notice {
            LossNotice::Silent => Ok(()),
            LossNotice::Prompt { session_id, prompt } => {
                self.notify_agent(
                    runtime,
                    "agent:session_lost",
                    json!({
                        "session_id": session_id,
                        "prompt": prompt,
                        "message": message
                    }),
                )
                .await
            }
            LossNotice::NewSession {
                only_with_conversations,
            } => {
                if only_with_conversations && !had_sessions {
                    return Ok(());
                }
                self.notify_agent(runtime, "agent:session_lost", json!({ "message": message }))
                    .await
            }
            LossNotice::Restore { session_id } => {
                self.notify_agent(
                    runtime,
                    "agent:session_restore_failed",
                    json!({ "session_id": session_id, "message": message }),
                )
                .await
            }
        }
    }
}
