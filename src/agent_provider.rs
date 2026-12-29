//! Select the configured backend and enforce Red's turn protocol around it.

use crate::{
    agent_backend::{backend::AgentBackend, ids::BackendKind, ledger::Ledger},
    agent_tools::EditorToolHost,
    claude::ClaudeBackend,
    codex::CodexBackend,
    config::AgentConfig,
    omp::OmpBackend,
};

/// Construct the backend without launching a worker until the first request.
pub(crate) fn open(config: &AgentConfig, host: EditorToolHost) -> Box<dyn AgentBackend> {
    let codex = Box::new(Ledger::new(CodexBackend::new(config, host.clone())));
    match config.backend {
        BackendKind::Codex => codex,
        BackendKind::Claude => Box::new(Ledger::new(ClaudeBackend::new(config, host, codex))),
        BackendKind::Omp => Box::new(Ledger::new(OmpBackend::new(config, host, codex))),
    }
}
