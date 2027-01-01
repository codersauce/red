//! Keeps snapshots readable for older versions of Red when they hold the conversation of
//! an agent that came later.
//!
//! Red 0.18 refuses a whole snapshot, unsaved text included, if `agent_conversation` names
//! an agent that it doesn't know. It skips a field that it doesn't know. A transcript
//! without a conversation it takes for one of Codex, so the transcript moves too.

use serde::{Deserialize, Deserializer, Serialize};

use super::SessionSnapshot;
use crate::agent_conversation::AgentConversationSnapshot;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaterAgent {
    conversation: AgentConversationSnapshot,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transcript: Option<String>,
}

/// What this version of Red can't read costs the conversation, not the snapshot.
pub(super) fn read<'de, D: Deserializer<'de>>(source: D) -> Result<Option<LaterAgent>, D::Error> {
    let value = serde_json::Value::deserialize(source)?;
    Ok(serde_json::from_value(value).unwrap_or_else(|error| {
        crate::log!("Left out the agent conversation of a session snapshot: {error}");
        None
    }))
}

impl SessionSnapshot {
    /// The bytes to store. The snapshot is the same afterwards.
    pub(super) fn encode(&mut self) -> serde_json::Result<Vec<u8>> {
        let is_later = |it: &mut AgentConversationSnapshot| it.backend.came_after_red_0_18();
        let resumable = self.agent_session_resumable;
        if let Some(conversation) = self.agent_conversation.take_if(is_later) {
            self.agent_session_resumable = false;
            self.later_agent = Some(LaterAgent {
                conversation,
                transcript: self.agent_transcript.take(),
            });
        }
        let encoded = serde_json::to_vec(self);
        self.bring_back_later_agent();
        self.agent_session_resumable = resumable;
        encoded
    }

    /// Puts the parts where the rest of Red looks for them.
    pub(super) fn bring_back_later_agent(&mut self) {
        if let Some(later) = self.later_agent.take() {
            self.agent_conversation = Some(later.conversation);
            self.agent_transcript = later.transcript;
            self.agent_session_resumable = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;
    use crate::{
        agent_backend::ids::BackendKind,
        session::{tests::snapshot, SessionStore},
    };

    fn snapshot_of(backend: BackendKind) -> SessionSnapshot {
        let mut conversation = AgentConversationSnapshot::new("thread-1", "/workspace");
        conversation.backend = backend;
        conversation.append_user("turn-1", "Continue the refactor");
        let mut snapshot = snapshot("unsaved");
        snapshot.agent_conversation = Some(conversation);
        snapshot.agent_transcript = Some("You: Continue the refactor".into());
        snapshot.agent_session_resumable = true;
        snapshot
    }

    fn stored(store: &SessionStore) -> Value {
        serde_json::from_slice(&std::fs::read(store.latest_path()).unwrap()).unwrap()
    }

    #[test]
    fn red_0_18_finds_only_agents_that_it_knows() {
        for backend in BackendKind::all() {
            let directory = tempfile::tempdir().unwrap();
            let store = SessionStore::new(directory.path());
            let mut snapshot = snapshot_of(backend);
            let conversation = snapshot.agent_conversation.clone();
            store.write(&mut snapshot).unwrap();

            // Red 0.18 has these two. Without a name it means Codex.
            let stored = stored(&store);
            let name = &stored["agent_conversation"]["backend"];
            assert!(name.is_null() || name == "claude", "{backend:?}: {name}");
            let is_known = !stored["agent_conversation"].is_null();
            assert_eq!(stored["agent_transcript"].is_string(), is_known);
            assert_eq!(stored["agent_session_resumable"], is_known);
            assert_eq!(stored.get("later_agent").is_none(), is_known);

            for snapshot in [snapshot, store.load().unwrap()] {
                assert_eq!(snapshot.agent_conversation, conversation, "{backend:?}");
                assert!(snapshot.agent_transcript.is_some() && snapshot.agent_session_resumable);
                assert!(snapshot.later_agent.is_none());
            }
        }
    }

    #[test]
    fn an_agent_unknown_here_costs_only_its_conversation() {
        let directory = tempfile::tempdir().unwrap();
        let store = SessionStore::new(directory.path());
        store.write(&mut snapshot_of(BackendKind::Omp)).unwrap();
        let mut newer = stored(&store);
        for later in [json!({"conversation": {"backend": "next"}}), json!(7)] {
            newer["later_agent"] = later;
            std::fs::write(store.latest_path(), newer.to_string()).unwrap();
            let restored = store.load().unwrap();
            assert_eq!(restored.buffers[0].contents, "unsaved");
            assert!(restored.agent_conversation.is_none());
            assert!(restored.agent_transcript.is_none());
        }
    }

    #[test]
    fn a_snapshot_from_before_this_field_keeps_its_conversation() {
        let directory = tempfile::tempdir().unwrap();
        let store = SessionStore::new(directory.path());
        let snapshot = snapshot_of(BackendKind::Omp);
        let older = serde_json::to_vec(&snapshot).unwrap();
        std::fs::write(store.latest_path(), older).unwrap();
        let restored = store.load().unwrap();
        assert_eq!(restored.agent_conversation, snapshot.agent_conversation);
    }
}
