//! Confirm the workspace before the first native agent thread can run.
//! The model picker can start a worker without starting a thread.
use super::*;
use crate::preferences::WorkspaceMode;
use crate::ui::{Confirmation, ConfirmationChoice};

pub(super) struct PendingStart {
    id: uuid::Uuid,
    root: PathBuf,
    cwd: PathBuf,
    request: Start,
    contract: u32,
}

pub(super) enum Start {
    New,
    Resume(String),
    Switch { session_id: String, resume: bool },
}

impl Start {
    async fn dispatch(
        self,
        editor: &mut Editor,
        runtime: &mut Runtime,
        cwd: PathBuf,
    ) -> anyhow::Result<()> {
        match self {
            Self::New => editor.agent_new_session(runtime, cwd).await,
            Self::Resume(id) => editor.agent_resume_session(runtime, cwd, id).await,
            Self::Switch { session_id, resume } => {
                editor
                    .agent_switch_session(runtime, cwd, session_id, resume)
                    .await
            }
        }
    }

    async fn cancel(
        self,
        editor: &mut Editor,
        runtime: &mut Runtime,
        message: &str,
    ) -> anyhow::Result<()> {
        match self {
            Self::New => {
                editor
                    .notify_agent(runtime, "agent:error", json!({ "message": message }))
                    .await
            }
            Self::Resume(id) | Self::Switch { session_id: id, .. } => {
                editor
                    .notify_agent(
                        runtime,
                        "agent:session_restore_failed",
                        json!({ "session_id": id, "message": message }),
                    )
                    .await
            }
        }
    }
}

impl Editor {
    pub(super) async fn start_agent_in_workspace(
        &mut self,
        runtime: &mut Runtime,
        cwd: PathBuf,
        request: Start,
    ) -> anyhow::Result<()> {
        use crate::agent_conversation::{NATIVE_CLAUDE_CONTRACT, NATIVE_CODEX_CONTRACT};
        let contract = self.agent_manager.agents().contract().get();
        if !matches!(contract, NATIVE_CLAUDE_CONTRACT | NATIVE_CODEX_CONTRACT) {
            return request.dispatch(self, runtime, cwd).await;
        }
        let claude = contract == NATIVE_CLAUDE_CONTRACT;
        let Ok(root) = cwd.canonicalize() else {
            return request
                .cancel(self, runtime, "Could not resolve the agent workspace.")
                .await;
        };
        let trusted = if claude {
            if let Some(mode) = self.preferences.claude_mode(&root) {
                self.apply_claude_mode(&root, mode);
                true
            } else {
                false
            }
        } else {
            self.preferences.trusts_native_codex(&root)
        };
        if trusted {
            return request.dispatch(self, runtime, cwd).await;
        }
        if self.current_dialog.is_some() {
            return request
                .cancel(
                    self,
                    runtime,
                    "Close the current dialog and retry to confirm the agent workspace.",
                )
                .await;
        }
        let id = uuid::Uuid::new_v4();
        let answer = |mode| Action::ConfirmAgentWorkspace { id, mode };
        let cancel = ConfirmationChoice::new("Cancel", Some('n'), answer(None));
        let (message, choices, escape) = if claude {
            (
                format!("Remember a Claude Code mode for {root:?}?\n\nClaude permissions lets allowed Bash commands run automatically. Red shows prompts from Claude. Ask every time requests a prompt for each command. Managed policy applies. Denied commands stay blocked.\n\nBash can change files outside this workspace and Red undo. Editor only disables Bash."),
                vec![
                    ConfirmationChoice::new("Claude permissions", None, answer(Some(WorkspaceMode::Provider))),
                    ConfirmationChoice::new("Ask every time", None, answer(Some(WorkspaceMode::AskEveryTime))),
                    ConfirmationChoice::new("Editor only", None, answer(Some(WorkspaceMode::EditorOnly))),
                    cancel,
                ],
                3,
            )
        } else {
            (
                format!("Allow native Codex in {root:?}?\n\nCommands can run automatically and change files outside Red undo. Codex may remember trust for the whole Git repository, including other worktrees.\n\nFor editor-only tools, restart with -c agent.native_codex=false."),
                vec![cancel, ConfirmationChoice::new("Trust workspace", None, answer(Some(WorkspaceMode::Provider)))],
                0,
            )
        };
        let dialog =
            Confirmation::new_choices(self, "Trust this workspace?", message, choices, 0, escape);
        self.pending_native_start = Some(PendingStart {
            id,
            root,
            cwd,
            request,
            contract,
        });
        self.current_dialog = Some(Box::new(dialog));
        Ok(())
    }

    pub(super) async fn confirm_agent_workspace(
        &mut self,
        runtime: &mut Runtime,
        id: uuid::Uuid,
        mode: Option<WorkspaceMode>,
    ) -> anyhow::Result<()> {
        let Some(pending) = self.pending_native_start.take_if(|p| p.id == id) else {
            return Ok(());
        };
        if mode.is_none()
            || (pending.contract == crate::agent_conversation::NATIVE_CODEX_CONTRACT
                && mode != Some(WorkspaceMode::Provider))
            || pending.contract != self.agent_manager.agents().contract().get()
            || pending.cwd.canonicalize().as_ref().ok() != Some(&pending.root)
        {
            return pending
                .request
                .cancel(
                    self,
                    runtime,
                    "Native session cancelled. No prompt was sent.",
                )
                .await;
        }
        let saved = if pending.contract == crate::agent_conversation::NATIVE_CLAUDE_CONTRACT {
            let mode = mode.unwrap();
            self.apply_claude_mode(&pending.root, mode);
            self.preferences.set_claude_mode(pending.root.clone(), mode)
        } else {
            self.preferences.trust_native_codex(pending.root.clone())
        };
        if saved.is_err() {
            self.set_routine_warning(Some(
                "Workspace trust applies only to this Red session. Could not save preferences."
                    .into(),
            ));
        }
        if mode == Some(WorkspaceMode::EditorOnly)
            && matches!(pending.request, Start::New)
            && self
                .restore_editor_only_start(runtime, &pending.root)
                .await?
        {
            return Ok(());
        }
        pending.request.dispatch(self, runtime, pending.cwd).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor() -> Editor {
        provider_editor(crate::agent_backend::ids::BackendKind::Codex)
    }

    fn provider_editor(backend: crate::agent_backend::ids::BackendKind) -> Editor {
        let mut config = crate::config::Config::default();
        config.agent.backend = backend;
        config.agent.claude_command = Some("/missing/test-claude".into());
        config.agent.command = Some("/missing/test-codex".into());
        let lsp = Box::new(crate::lsp::LspManager::new(config.lsp.clone()));
        let mut editor = Editor::with_size(
            lsp,
            100,
            30,
            config,
            crate::theme::Theme::default(),
            vec![Buffer::new(None, String::new())],
        )
        .unwrap();
        editor.test_disable_terminal_output();
        editor
    }

    #[tokio::test]
    async fn native_thread_starts_and_restores_require_workspace_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().canonicalize().unwrap();
        for request in [
            Start::New,
            Start::Resume("thread".into()),
            Start::Switch {
                session_id: "other".into(),
                resume: false,
            },
        ] {
            let mut editor = editor();
            let mut runtime = Runtime::new();
            editor
                .start_agent_in_workspace(&mut runtime, cwd.clone(), request)
                .await
                .unwrap();
            let id = editor.pending_native_start.as_ref().unwrap().id;
            assert!(!editor.agent_manager.is_running());
            editor
                .confirm_agent_workspace(
                    &mut runtime,
                    uuid::Uuid::new_v4(),
                    Some(WorkspaceMode::Provider),
                )
                .await
                .unwrap();
            assert!(!editor.preferences.trusts_native_codex(&cwd));
            editor
                .confirm_agent_workspace(&mut runtime, id, None)
                .await
                .unwrap();
            assert!(editor.pending_native_start.is_none());
            editor
                .confirm_agent_workspace(&mut runtime, id, Some(WorkspaceMode::Provider))
                .await
                .unwrap();
            assert!(!editor.preferences.trusts_native_codex(&cwd));
        }
    }

    #[test]
    fn legacy_claude_trust_does_not_grant_automatic_execution() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        let root = dir.path().canonicalize().unwrap();
        std::fs::write(
            &path,
            json!({"native_claude_workspaces":[root]}).to_string(),
        )
        .unwrap();
        let saved = crate::preferences::PreferencesStore::load(path);
        assert_eq!(saved.claude_mode(&root), Some(WorkspaceMode::AskEveryTime));
    }

    #[tokio::test]
    async fn claude_requires_its_own_workspace_trust_even_after_codex_approval() {
        for mode in [
            WorkspaceMode::Provider,
            WorkspaceMode::AskEveryTime,
            WorkspaceMode::EditorOnly,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let cwd = dir.path().canonicalize().unwrap();
            let path = cwd.join("preferences.json");
            let mut editor = provider_editor(crate::agent_backend::ids::BackendKind::Claude);
            editor.preferences = crate::preferences::PreferencesStore::load(&path);
            editor.preferences.trust_native_codex(cwd.clone()).unwrap();
            let mut runtime = Runtime::new();
            editor
                .start_agent_in_workspace(&mut runtime, cwd.clone(), Start::New)
                .await
                .unwrap();
            let id = editor.pending_native_start.as_ref().unwrap().id;
            assert!(editor.preferences.claude_mode(&cwd).is_none());
            editor.current_dialog = None;
            editor
                .confirm_agent_workspace(&mut runtime, id, Some(mode))
                .await
                .unwrap();
            let saved = crate::preferences::PreferencesStore::load(path);
            assert_eq!(saved.claude_mode(&cwd), Some(mode));
            let mut restarted = provider_editor(crate::agent_backend::ids::BackendKind::Claude);
            restarted.preferences =
                crate::preferences::PreferencesStore::load(cwd.join("preferences.json"));
            restarted.restore_claude_mode(&cwd);
            assert_eq!(
                restarted.agent_manager.agents().contract(),
                editor.agent_manager.agents().contract()
            );
            for key in ["transcript", "prompt_history"] {
                let archived = restarted.scoped_plugin_storage_key("agent", key);
                let prefix = if mode == WorkspaceMode::EditorOnly {
                    "claude."
                } else {
                    "claude-native."
                };
                assert!(archived.starts_with(&format!("{prefix}{key}:")));
            }
            assert!(saved.claude_mode(&cwd.join("other")).is_none());
            assert_eq!(
                editor.agent_manager.agents().contract().get()
                    == crate::agent_conversation::NATIVE_CLAUDE_CONTRACT,
                mode != WorkspaceMode::EditorOnly
            );
        }
    }

    #[tokio::test]
    async fn first_editor_only_choice_resumes_the_saved_claude_thread_before_sending() {
        use crate::agent_backend::ids::BackendKind;
        use crate::agent_conversation::AgentConversationSnapshot;
        use crate::editor::agent_continuity::ConversationStore;

        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().canonicalize().unwrap();
        let mut store = ConversationStore::new(cwd.join("claude"));
        let mut saved = AgentConversationSnapshot::new("old", cwd.to_string_lossy());
        saved.backend = BackendKind::Claude;
        saved.append_user("t1", "Remember HERON");
        store.claim(&cwd).unwrap();
        assert!(store.save(&cwd, &saved).unwrap());
        store.release_all();

        let mut editor = provider_editor(BackendKind::Claude);
        editor.preferences =
            crate::preferences::PreferencesStore::load(cwd.join("preferences.json"));
        editor.enable_agent_continuity(cwd.clone());
        let mut runtime = Runtime::new();
        editor.handle_agent_pane_request(PluginRequest::AgentSubmit {
            text: "What was the word?".into(),
            transcript: String::new(),
        });
        editor.agent_pane.drain(
            || cwd.clone(),
            |r| {
                assert!(matches!(r, PluginRequest::AgentNewSession { .. }));
            },
        );
        editor
            .start_agent_in_workspace(&mut runtime, cwd.clone(), Start::New)
            .await
            .unwrap();
        let id = editor.pending_native_start.as_ref().unwrap().id;
        editor.current_dialog = None;
        editor
            .confirm_agent_workspace(&mut runtime, id, Some(WorkspaceMode::EditorOnly))
            .await
            .unwrap();

        assert_eq!(editor.agent_manager.conversation(), Some(&saved));
        let mut effects = vec![];
        editor.agent_pane.drain(|| cwd.clone(), |r| effects.push(r));
        assert!(
            matches!(effects.as_slice(), [PluginRequest::AgentResumeSession { session_id, .. }] if session_id == "old")
        );
        editor
            .agent_pane
            .observe("agent:session_restored", &json!({"session_id":"old"}));
        effects.clear();
        editor.agent_pane.drain(|| cwd.clone(), |r| effects.push(r));
        assert!(
            matches!(effects.as_slice(), [PluginRequest::AgentPrompt { session_id, text }] if session_id == "old" && text == "What was the word?")
        );
    }

    #[tokio::test]
    async fn confirmed_workspace_is_remembered_without_trusting_its_parent_or_siblings() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().canonicalize().unwrap();
        let path = cwd.join("preferences.json");
        let mut editor = editor();
        editor.preferences = crate::preferences::PreferencesStore::load(&path);
        let mut runtime = Runtime::new();
        editor
            .start_agent_in_workspace(&mut runtime, cwd.clone(), Start::New)
            .await
            .unwrap();
        let id = editor.pending_native_start.as_ref().unwrap().id;
        editor.current_dialog = None;
        editor
            .confirm_agent_workspace(&mut runtime, id, Some(WorkspaceMode::Provider))
            .await
            .unwrap();
        let saved = crate::preferences::PreferencesStore::load(path);
        assert!(saved.trusts_native_codex(&cwd));
        assert!(saved.claude_mode(&cwd).is_none());
        assert!(!saved.trusts_native_codex(cwd.parent().unwrap()));
        assert!(!saved.trusts_native_codex(&cwd.join("other")));
        editor
            .start_agent_in_workspace(&mut runtime, cwd, Start::New)
            .await
            .unwrap();
        assert!(editor.pending_native_start.is_none());
    }
}
