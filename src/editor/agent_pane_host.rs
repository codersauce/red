//! Editor glue for the core-owned Agent pane lifecycle in [`super::agent_pane`].
//!
//! Every agent notification the editor sends to plugins passes through
//! [`Editor::notify_agent`], which first feeds it to the pane state machine. Pane
//! effects are queued and run by [`Editor::drain_agent_pane_effects`], which turns
//! them into the existing agent host requests and publishes the pane snapshot.

use super::agent_pane::{
    AgentInterruptionChoice, AgentPaneEffect, AgentPaneLifecycle, AgentPanePrompt,
    AgentPaneSnapshot, AgentSubmitResult,
};
use super::*;

/// Bridges the pane's lifecycle to plugin intents and publishes state before
/// dispatching its effects. Access to the lifecycle is confined to transitions.
#[derive(Default)]
pub(crate) struct AgentPaneHost {
    lifecycle: AgentPaneLifecycle,
    effects: Vec<AgentPaneEffect>,
    published: Option<AgentPaneSnapshot>,
    dirty: bool,
}

#[derive(PartialEq, Eq)]
pub(crate) enum PaneIntentResult {
    Applied,
    QueueFull,
    Unrelated,
}

impl AgentPaneHost {
    pub(crate) fn new(backend: BackendKind) -> Self {
        let mut pane = Self::default();
        pane.lifecycle.backend = backend;
        pane
    }

    pub(crate) fn apply(&mut self, request: &mut PluginRequest) -> PaneIntentResult {
        let pane = &mut self.lifecycle;
        let mut outcome = PaneIntentResult::Applied;
        let effects = match request {
            PluginRequest::AgentSubmit { text, transcript } => {
                let (result, effects) = pane.submit(std::mem::take(text), transcript);
                if result == AgentSubmitResult::QueueFull {
                    outcome = PaneIntentResult::QueueFull;
                }
                effects
            }
            PluginRequest::AgentStop => pane.stop(),
            PluginRequest::AgentSendQueued { transcript } => pane.send_queued(transcript),
            PluginRequest::AgentDiscardQueued => {
                pane.discard_queued();
                Vec::new()
            }
            PluginRequest::AgentReset { start } => {
                let mut effects = pane.reset();
                if *start {
                    effects.extend(pane.start());
                }
                effects
            }
            PluginRequest::AgentPrepare => pane.prepare(),
            PluginRequest::AgentResolveInterruption { choice, transcript } => {
                let Some(choice) = AgentInterruptionChoice::parse(choice) else {
                    log!("unknown agent interruption choice: {choice}");
                    return outcome;
                };
                pane.resolve_interruption(choice, transcript)
            }
            _ => return PaneIntentResult::Unrelated,
        };
        self.dirty = true;
        self.effects.extend(effects);
        outcome
    }

    pub(crate) fn observe(&mut self, event: &str, payload: &Value) {
        self.dirty = true;
        self.effects.extend(self.lifecycle.observe(event, payload));
    }

    pub(super) fn forget_terminal(&mut self, terminal: BufferId) -> bool {
        self.lifecycle.forget_terminal(terminal)
    }

    /// The pane's own message that is being sent, not one of a plugin.
    pub(super) fn sending(&self, session: &str, text: &str) -> Option<AgentPanePrompt> {
        self.lifecycle.sending(session, text).cloned()
    }

    pub(super) fn unconfirmed_loss(&mut self, session: &str, turn: &str) {
        self.lifecycle.check_on_resume(session, turn);
    }

    pub(super) fn check_delivery(
        &mut self,
        session: &str,
        history: &crate::agent_backend::types::RestoredHistory,
    ) {
        self.lifecycle.check_delivery(session, Some(history));
    }

    pub(super) fn switch_pending(&mut self, session_id: &str) -> bool {
        self.dirty = true;
        self.lifecycle.switch_pending(session_id)
    }

    pub(super) fn session_closed(&mut self, session_id: &str) {
        self.dirty = true;
        self.lifecycle.session_closed(session_id)
    }

    pub(crate) fn pending_snapshot(&mut self) -> Option<AgentPaneSnapshot> {
        if !self.dirty && self.published.is_some() {
            return None;
        }
        let snapshot = self.lifecycle.snapshot();
        if self.published.as_ref() == Some(&snapshot) {
            self.dirty = false;
            return None;
        }
        Some(snapshot)
    }

    pub(crate) fn mark_published(&mut self, snapshot: AgentPaneSnapshot) {
        self.published = Some(snapshot);
        self.dirty = false;
    }

    #[cfg(test)]
    pub(crate) fn snapshot(&self) -> AgentPaneSnapshot {
        self.lifecycle.snapshot()
    }

    pub(crate) fn drain(&mut self, cwd: impl Fn() -> PathBuf, mut send: impl FnMut(PluginRequest)) {
        for effect in self.effects.drain(..) {
            match effect {
                AgentPaneEffect::StartSession => {
                    let cwd = cwd();
                    send(PluginRequest::AgentNewSession { cwd });
                }
                AgentPaneEffect::ResumeSession { session_id, cwd } => {
                    send(PluginRequest::AgentResumeSession {
                        cwd: PathBuf::from(cwd),
                        session_id,
                    });
                }
                AgentPaneEffect::Dispatch {
                    session_id,
                    wire_text,
                } => {
                    send(PluginRequest::AgentPrompt {
                        session_id,
                        text: wire_text,
                    });
                }
                AgentPaneEffect::Interrupt { session_id } => {
                    send(PluginRequest::AgentCancel { session_id });
                }
                AgentPaneEffect::CloseSession { session_id } => {
                    send(PluginRequest::AgentCloseSession { session_id });
                }
                AgentPaneEffect::ForgetSession { session_id } => {
                    send(PluginRequest::AgentCloseSession {
                        session_id: session_id.clone(),
                    });
                    send(PluginRequest::AgentForgetSession { session_id });
                }
            }
        }
    }
}

impl Editor {
    /// Sends an agent notification to plugins after updating the pane lifecycle.
    pub(super) async fn notify_agent(
        &mut self,
        runtime: &mut Runtime,
        event: &str,
        payload: Value,
    ) -> anyhow::Result<()> {
        self.agent_pane.observe(event, &payload);
        self.plugin_registry.notify(runtime, event, payload).await
    }

    pub(super) fn handle_agent_pane_request(&mut self, mut request: PluginRequest) {
        let terminals = match &request {
            PluginRequest::AgentSubmit { text, .. } => Some(self.terminals_named_in(text)),
            _ => None,
        };
        match self.agent_pane.apply(&mut request) {
            PaneIntentResult::Applied => {
                if let Some(terminals) = terminals {
                    self.agent_pane.lifecycle.attach_terminals(terminals);
                }
            }
            PaneIntentResult::QueueFull => self.set_notification_message(
                Severity::Warning,
                Some("Agent follow-up queue is full".to_string()),
            ),
            PaneIntentResult::Unrelated => unreachable!("expected Agent pane request"),
        }
    }

    pub(super) async fn drain_agent_pane_effects(
        &mut self,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        if let Some(snapshot) = self.agent_pane.pending_snapshot() {
            self.plugin_registry
                .notify(
                    runtime,
                    "agent:pane_state",
                    serde_json::to_value(&snapshot)?,
                )
                .await?;
            self.agent_pane.mark_published(snapshot);
        }
        self.agent_pane.drain(
            || std::env::current_dir().unwrap_or_else(|_| get_workspace_path()),
            |request| runtime.send_request(request),
        );
        Ok(())
    }
}
