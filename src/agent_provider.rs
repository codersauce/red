//! Select the configured backend and enforce Red's turn protocol around it.

use crate::{
    agent_backend::{backend::AgentBackend, ledger::Ledger},
    agent_tools::EditorToolHost,
    codex::CodexBackend,
    config::AgentConfig,
};

/// Construct the backend without launching a worker until the first request.
pub(crate) fn open(config: &AgentConfig, host: EditorToolHost) -> Box<dyn AgentBackend> {
    Box::new(Ledger::new(CodexBackend::new(config, host)))
}
