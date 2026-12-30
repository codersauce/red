//! Dispatch and settlement of one-shot plugin requests to the agent bridge.

use super::agent_commands::query_failure;
use super::*;
use crate::agent_backend::{
    backend::{AgentBackend, AgentError},
    ids::{QueryId, SessionId},
    types::ModelQuery,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum CallbackKind {
    Model,
    SessionList,
    SessionPreview,
    CommitMessage,
}

impl CallbackKind {
    /// Preserve the backend's protocol field names, including camelCase.
    pub(crate) fn payload(self, result: Result<impl Serialize, String>) -> Value {
        match result {
            Ok(value) => {
                let mut payload = json!(value);
                payload["error"] = json!("");
                payload
            }
            Err(error) => self.failure(error),
        }
    }

    pub(super) fn failure(self, error: String) -> Value {
        match self {
            Self::Model => json!({"error":error}),
            Self::SessionList => json!({"sessions":[],"error":error}),
            Self::SessionPreview => {
                json!({"session_id":"","prompt":"","response":"","error":error})
            }
            Self::CommitMessage => json!({"message":"","error":error}),
        }
    }
}

impl Editor {
    pub(super) async fn submit_agent_callback(
        &mut self,
        runtime: &mut Runtime,
        request_id: RequestId,
        kind: CallbackKind,
        root: PathBuf,
        send: impl FnOnce(&mut dyn AgentBackend, QueryId) -> Result<(), AgentError>,
    ) -> anyhow::Result<()> {
        self.settle_ended_agent(runtime).await?;
        let backend = self.agent_manager.agents().kind();
        let result = self.ensure_agent(&root).and_then(|()| {
            send(self.agent_manager.agents_mut(), QueryId(request_id.get()))
                .map_err(|error| query_failure(backend, error))
        });
        if let Err(error) = result {
            self.resolve_agent_callback(runtime, request_id, kind.failure(error.to_string()))
                .await?;
        }
        Ok(())
    }

    pub(super) async fn resolve_agent_callback(
        &mut self,
        runtime: &mut Runtime,
        id: RequestId,
        payload: Value,
    ) -> anyhow::Result<()> {
        self.plugin_registry
            .resolve_request(runtime, id, payload)
            .await?;
        Ok(())
    }

    pub(super) async fn handle_agent_model_request(
        &mut self,
        runtime: &mut Runtime,
        request_id: RequestId,
        request: ModelQuery,
    ) -> anyhow::Result<()> {
        if let ModelQuery::Set {
            session_id,
            selection,
        } = &request
        {
            if selection.model.trim().is_empty() {
                self.plugin_registry
                    .resolve_request(runtime, request_id, json!({"error": "Choose a model"}))
                    .await?;
                return Ok(());
            }
            let current = self.agent_manager.conversation_snapshot();
            if session_id.is_empty() && current.is_none() {
                self.agent_manager.set_next_model(selection.clone());
                self.plugin_registry
                    .resolve_request(runtime, request_id, json!({"accepted": true, "error": ""}))
                    .await?;
                return Ok(());
            }
            if current
                .as_ref()
                .is_none_or(|conversation| conversation.thread_id != *session_id)
            {
                self.plugin_registry
                    .resolve_request(
                        runtime,
                        request_id,
                        json!({"error": "The agent conversation changed; choose its model again"}),
                    )
                    .await?;
                return Ok(());
            }
        }
        let cwd = get_workspace_path();
        if self.agent_manager.agents().kind() == crate::agent_backend::ids::BackendKind::Omp
            && !matches!(request, ModelQuery::Set { .. })
            && cwd
                .canonicalize()
                .ok()
                .is_none_or(|root| !self.preferences.trusts_omp(&root))
        {
            self.plugin_registry
                .resolve_request(
                    runtime,
                    request_id,
                    json!({"error": "Trust this workspace before oh-my-pi reads its models"}),
                )
                .await?;
            return Ok(());
        }
        self.submit_agent_callback(
            runtime,
            request_id,
            CallbackKind::Model,
            cwd,
            |agents, id| match request {
                ModelQuery::ReadDefault { cwd } => agents.default_model(id, &cwd),
                ModelQuery::List => agents.list_models(id),
                ModelQuery::Set {
                    session_id,
                    selection,
                } => agents.set_model(id, &SessionId::from_raw(session_id), selection),
            },
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::test_agent::{AgentCommand, AgentTestHandle};

    #[test]
    fn model_catalog_callback_preserves_protocol_field_names() {
        let payload = CallbackKind::Model.payload(Ok(
            json!({"models":[{"model":"test","displayName":"Test","supportedReasoningEfforts":[{"reasoningEffort":"high"}]}]}),
        ));
        assert_eq!(payload["models"][0]["displayName"], "Test");
        assert_eq!(
            payload["models"][0]["supportedReasoningEfforts"][0]["reasoningEffort"],
            "high"
        );
        assert_eq!(payload["error"], "");
    }

    async fn callback_fixture() -> (tempfile::TempDir, Editor, Runtime) {
        while ACTION_DISPATCHER.try_recv_request().is_some() {}
        let plugin_root = tempfile::tempdir().unwrap();
        let plugin_path = plugin_root.path().join("model-preview.lua");
        std::fs::write(&plugin_path, r#"
local red = require("red")
red.command {
    name = "PreviewModel",
    run = function(ctx)
        ctx.agent.read_default_model(function(result) ctx.ui.message("preview:" .. result.error) end)
    end,
}
red.command {
    name = "DraftCommit",
    run = function(ctx)
        local context = { branch = "main", staged_diff = "diff", recent_commits = "" }
        ctx.agent.generate_commit_message(".", context, function(result)
            ctx.ui.message("draft:" .. (result.message or "missing") .. ":" .. (result.error or ""))
        end)
    end,
}
red.on("agent:session_lost", function(ctx) ctx.ui.message("unexpected conversation loss") end)
"#).unwrap();
        let config = Config::default();
        let lsp = Box::new(crate::lsp::LspManager::new(config.lsp.clone()));
        let mut editor = Editor::with_size(
            lsp,
            80,
            24,
            config,
            Theme::default(),
            vec![Buffer::new(None, String::new())],
        )
        .unwrap();
        editor.test_disable_terminal_output();
        let mut runtime = Runtime::new();
        editor
            .plugin_registry
            .add("model_preview", plugin_path.to_string_lossy().as_ref());
        editor
            .plugin_registry
            .initialize(&mut runtime)
            .await
            .unwrap();
        (plugin_root, editor, runtime)
    }

    #[tokio::test]
    async fn an_early_bridge_shutdown_finishes_a_pending_commit_callback_once() {
        let (_root, mut editor, mut runtime) = callback_fixture().await;
        let agent = AgentTestHandle::install(&mut editor);
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());
        runtime.execute_command("DraftCommit").await.unwrap();
        editor
            .service_background(&mut buffer, &mut runtime)
            .await
            .unwrap();
        agent.lose("bridge ended");
        for _ in 0..2 {
            editor.settle_ended_agent(&mut runtime).await.unwrap();
        }
        let Some(PluginRequest::Action(Action::Print(message))) =
            ACTION_DISPATCHER.try_recv_request()
        else {
            panic!("missing commit callback")
        };
        assert_eq!(message, "draft::bridge ended");
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[tokio::test]
    async fn metadata_only_bridge_failure_resolves_callback_without_session_loss() {
        let (_root, mut editor, mut runtime) = callback_fixture().await;
        runtime.execute_command("PreviewModel").await.unwrap();
        let agent = AgentTestHandle::install(&mut editor);
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());
        editor
            .service_background(&mut buffer, &mut runtime)
            .await
            .unwrap();
        assert_eq!(agent.commands(), [AgentCommand::DefaultModel]);
        agent.lose("Codex app-server failed: preview unavailable");
        editor
            .service_background(&mut buffer, &mut runtime)
            .await
            .unwrap();
        assert!(editor
            .last_error
            .as_deref()
            .is_some_and(|message| message.starts_with("preview:")
                && message.contains("preview unavailable")));
        assert!(!editor.agent_manager.is_running());
        assert!(ACTION_DISPATCHER.try_recv_request().is_none());
    }

    #[test]
    fn agent_header_shortcuts_precede_composer_input_and_preserve_focus_and_draft() {
        let config = Config::default();
        let lsp = Box::new(crate::lsp::LspManager::new(config.lsp.clone()));
        let mut editor = Editor::with_size(
            lsp,
            100,
            30,
            config,
            Theme::default(),
            vec![Buffer::new(None, String::new())],
        )
        .unwrap();
        editor.test_disable_terminal_output();
        editor.panel_manager.create_text_panel(
            "agent-conversation".into(),
            plugin::PanelConfig {
                title: Some("Agent".into()),
                composer: Some(plugin::TextPanelComposerConfig {
                    placeholder: "Ask".into(),
                    rows: 3,
                }),
                header_actions: [
                    ("sessions", "Sessions", "Alt-s"),
                    ("new", "New", "Alt-n"),
                    ("clear", "Clear", "Alt-c"),
                    ("close", "×", "Alt-w"),
                ]
                .into_iter()
                .map(|(id, label, key)| plugin::TextPanelHeaderAction {
                    id: id.into(),
                    key: key.into(),
                    label: label.into(),
                    compact_label: None,
                    ..Default::default()
                })
                .collect(),
                ..Default::default()
            },
        );
        editor.panel_manager.set_text_panel_header_detail(
            "agent-conversation",
            Some(plugin::TextPanelHeaderDetail {
                text: "Codex".into(),
                secondary: String::new(),
                compact_text: String::new(),
                action: Some("model".into()),
                shortcut: Some("Alt-m".into()),
            }),
        );
        editor
            .panel_manager
            .focus_text_panel_composer("agent-conversation");
        editor
            .panel_manager
            .handle_focused_text_input(&Event::Paste("unfinished draft".into()), 100);
        let model_key = Event::Key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::ALT));
        for composer in [true, false] {
            if !composer {
                editor.panel_manager.focus_focused_text_scrollback(100);
            }
            let before = editor.panel_manager.snapshot(100);
            let action = editor.handle_panel_event(&model_key, None).unwrap();
            assert!(
                matches!(action, KeyAction::Multiple(actions) if actions.iter().any(|action| matches!(action, Action::NotifyPlugins(name, payload) if name == "panel:event:agent-conversation" && payload["action"] == "model")))
            );
            assert_eq!(editor.panel_manager.snapshot(100), before);
            assert!(editor
                .panel_manager
                .surface_actions()
                .iter()
                .any(|action| action.key == "Alt-m"));
        }
        for (key, expected) in [
            ('s', "sessions"),
            ('n', "new"),
            ('c', "clear"),
            ('w', "close"),
        ] {
            let key = Event::Key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::ALT));
            let action = editor.handle_panel_event(&key, None).unwrap();
            assert!(
                matches!(action, KeyAction::Multiple(actions) if actions.iter().any(|action| matches!(action, Action::NotifyPlugins(name, payload) if name == "panel:event:agent-conversation" && payload["action"] == expected))),
                "header shortcut did not dispatch {expected}"
            );
        }
        editor.panel_manager.set_text_panel_header_detail(
            "agent-conversation",
            Some(plugin::TextPanelHeaderDetail {
                text: "Previous sessions".into(),
                secondary: "Red".into(),
                compact_text: "Red".into(),
                action: Some("session_scope".into()),
                shortcut: Some("Alt-s".into()),
            }),
        );
        assert_eq!(
            editor
                .panel_manager
                .header_shortcut_event("Alt-s")
                .unwrap()
                .action,
            "session_scope"
        );
        assert_eq!(
            editor
                .panel_manager
                .surface_actions()
                .iter()
                .filter(|action| action.key == "Alt-s")
                .count(),
            1
        );
        assert!(editor.panel_manager.enter_text_panel_context(
            "agent-conversation",
            "Search previous sessions".to_string(),
        ));
        let preview_key = Event::Key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::ALT));
        let preview = editor.handle_panel_event(&preview_key, None).unwrap();
        assert!(matches!(
            preview,
            KeyAction::Multiple(actions)
                if actions.iter().any(|action| matches!(
                    action,
                    Action::NotifyPlugins(name, payload)
                        if name == "panel:event:agent-conversation"
                            && payload["action"] == "session_preview"
                ))
        ));
        assert!(editor
            .panel_manager
            .surface_actions()
            .iter()
            .any(|action| action.key == "Alt-p"));
        assert!(editor
            .panel_manager
            .exit_text_panel_context("agent-conversation"));
        editor
            .panel_manager
            .create_text_panel("other".into(), plugin::PanelConfig::default());
        editor.panel_manager.focus_panel("other", 100);
        assert!(editor
            .panel_manager
            .header_shortcut_event("Alt-m")
            .is_none());
    }

    #[tokio::test]
    async fn browser_resumes_only_sessions_with_a_known_compatible_tool_catalog() {
        use crate::agent_conversation::{AgentConversationSnapshot, AGENT_TOOL_CONTRACT_VERSION};
        let current = AGENT_TOOL_CONTRACT_VERSION;
        for (stamp, resume, expected) in [
            (None, true, None),
            (Some(0), true, Some(0)),
            (Some(current), true, Some(current)),
            (Some(current), false, None),
        ] {
            let (root, mut editor, mut runtime) = callback_fixture().await;
            let agent = AgentTestHandle::install(&mut editor);
            if let Some(stamp) = stamp {
                let mut snapshot =
                    AgentConversationSnapshot::new("old", root.path().to_string_lossy());
                snapshot.tool_contract_version = stamp;
                editor.agent_manager.restore_conversation(snapshot);
            }
            editor
                .agent_switch_session(
                    &mut runtime,
                    root.path().to_path_buf(),
                    "old".into(),
                    resume,
                )
                .await
                .unwrap();
            assert_eq!(
                agent.commands(),
                [AgentCommand::Restore {
                    session: "old".into(),
                    contract: expected,
                }],
                "stamp {stamp:?}, resume {resume}"
            );
        }
    }

    #[test]
    fn session_callback_adds_empty_error_without_renaming_fields() {
        let payload = CallbackKind::SessionList.payload(Ok(json!({
            "sessions": [{"id": "one", "updated_at": 42, "is_red": true}]
        })));
        assert_eq!(payload["sessions"][0]["updated_at"], 42);
        assert_eq!(payload["sessions"][0]["is_red"], true);
        assert_eq!(payload["error"], "");
    }

    #[test]
    fn preview_callback_preserves_the_latest_exchange() {
        let payload = CallbackKind::SessionPreview.payload(Ok(json!({
            "session_id":"one", "prompt":"Question", "response":"Answer"
        })));
        assert_eq!(payload["prompt"], "Question");
        assert_eq!(payload["response"], "Answer");
        assert_eq!(payload["error"], "");
    }
}
