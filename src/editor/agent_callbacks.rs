//! Dispatch and settlement of one-shot plugin requests to the agent bridge.

use super::*;
use crate::agent_backend::types::ModelQuery;

/// Unknown or obsolete tool catalogs must be replaced by a fresh Red thread.
pub(super) fn session_switch_command(
    cwd: PathBuf,
    session_id: String,
    tool_contract_version: Option<u32>,
) -> CodexCommand {
    if tool_contract_version == Some(crate::agent_conversation::AGENT_TOOL_CONTRACT_VERSION) {
        CodexCommand::ResumeSession { cwd, session_id }
    } else {
        CodexCommand::ContinueSession { cwd, session_id }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum CallbackKind {
    Model,
    SessionList,
    SessionPreview,
    CommitMessage,
}

impl CallbackKind {
    /// Preserve the backend's protocol field names, including camelCase.
    pub(super) fn payload(self, result: Result<impl Serialize, String>) -> Value {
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
        command: CodexCommand,
    ) -> anyhow::Result<()> {
        if self.agent_manager.is_task_finished() {
            self.finish_agent_bridge(runtime, "Codex app-server stopped unexpectedly")
                .await?;
        }
        let initial = !self.agent_manager.has_bridge();
        let result = self.ensure_agent_bridge(&root).and_then(|()| {
            if initial && kind != CallbackKind::CommitMessage {
                self.agent_manager.mark_model_only_bridge();
            }
            self.agent_manager
                .bridge()
                .ok_or_else(|| anyhow::anyhow!("Codex app-server did not start"))?
                .try_send(command)
        });
        match result {
            Ok(()) => {
                self.agent_manager.register_callback(request_id, kind);
                Ok(())
            }
            Err(error) => {
                self.resolve_agent_callback(runtime, request_id, kind.failure(error.to_string()))
                    .await
            }
        }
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

    pub(super) async fn complete_agent_callback(
        &mut self,
        runtime: &mut Runtime,
        id: i64,
        result: Result<impl Serialize, String>,
    ) -> anyhow::Result<()> {
        let id = RequestId::from_raw(id);
        if let Some(kind) = self.agent_manager.take_callback(id) {
            self.resolve_agent_callback(runtime, id, kind.payload(result))
                .await?;
        }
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
        self.submit_agent_callback(
            runtime,
            request_id,
            CallbackKind::Model,
            get_workspace_path(),
            CodexCommand::ModelRequest {
                request_id: request_id.get(),
                request,
            },
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let plugin_path = plugin_root.path().join("model-preview.hk");
        std::fs::write(&plugin_path, r#"
            pub fn activate() {
                red::add_command("PreviewModel", preview);
                red::on("agent:session_lost", lost);
                red::add_command("DraftCommit", draft);
            }
            fn preview() { red::request("AgentReadDefaultModel", loaded); }
            fn loaded(result: Json) { red::execute("Print", "preview:" + red::string(result.error, "")); }
            fn draft() { red::request("GenerateCommitMessage", drafted, ".", Json {
                branch: "main", staged_diff:"diff", recent_commits:""
            }); }
            fn drafted(result:Json) { red::execute("Print", "draft:" + red::string(result.message, "missing") + ":" + red::string(result.error, "")); }
            fn lost(event: Json) { red::execute("Print", "unexpected conversation loss"); }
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
        let (bridge, worker) = CodexBridge::channel(NonZeroUsize::new(1).unwrap());
        editor.agent_manager.set_bridge(bridge);
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());
        runtime.execute_command("DraftCommit").await.unwrap();
        editor
            .service_background(&mut buffer, &mut runtime)
            .await
            .unwrap();
        drop(worker);
        for _ in 0..2 {
            editor
                .finish_agent_bridge(&mut runtime, "bridge ended")
                .await
                .unwrap();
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
        let request_id = match ACTION_DISPATCHER.recv_request() {
            PluginRequest::AgentModelRequest { request_id, .. } => request_id,
            _ => panic!("expected model preview request"),
        };
        let (bridge, worker) = CodexBridge::channel(NonZeroUsize::new(1).unwrap());
        drop(worker);
        editor.agent_manager.set_bridge(bridge);
        editor.agent_manager.mark_model_only_bridge();
        editor
            .agent_manager
            .register_callback(request_id, CallbackKind::Model);
        editor
            .agent_manager
            .set_task(tokio::spawn(async { anyhow::bail!("preview unavailable") }));
        while !editor.agent_manager.is_task_finished() {
            tokio::task::yield_now().await;
        }
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());
        editor
            .service_background(&mut buffer, &mut runtime)
            .await
            .unwrap();
        assert!(editor
            .last_error
            .as_deref()
            .is_some_and(|message| message.starts_with("preview:")
                && message.contains("preview unavailable")));
        assert!(!editor.agent_manager.has_bridge());
        assert!(editor.agent_manager.drain_callbacks().is_empty());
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
        editor.panel_manager.focus_panel("other");
        assert!(editor
            .panel_manager
            .header_shortcut_event("Alt-m")
            .is_none());
    }

    #[test]
    fn browser_resumes_only_sessions_with_a_known_compatible_tool_catalog() {
        for version in [None, Some(0)] {
            assert!(matches!(
                session_switch_command(PathBuf::from("/workspace"), "old".into(), version),
                CodexCommand::ContinueSession { session_id, .. } if session_id == "old"
            ));
        }
        assert!(matches!(
            session_switch_command(
                PathBuf::from("/workspace"),
                "compatible".into(),
                Some(crate::agent_conversation::AGENT_TOOL_CONTRACT_VERSION),
            ),
            CodexCommand::ResumeSession { session_id, .. } if session_id == "compatible"
        ));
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
