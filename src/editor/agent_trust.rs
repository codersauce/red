//! Hand workspace trust to Claude Code or confirm a native Codex workspace.
//! The model picker can start a worker without starting a thread.
use super::*;
use crate::ui::{Confirmation, ConfirmationChoice};

pub(super) struct PendingStart {
    id: uuid::Uuid,
    root: PathBuf,
    cwd: PathBuf,
    request: Start,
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
    pub(super) async fn start_interactive_agent(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
        cwd: PathBuf,
        request: Start,
    ) -> anyhow::Result<()> {
        if self.terminal_active
            && self.agent_manager.agents().kind() == crate::agent_backend::ids::BackendKind::Claude
        {
            if let Some(mut command) =
                crate::claude::launch::trust_command(&self.config.agent, &cwd)
            {
                // Let Claude render its own first-run UI on the real terminal.
                // Never send the user's prompt or answer on their behalf.
                self.cleanup()?;
                let status = command.status();
                self.reenter_terminal(buffer)?;
                if !status.is_ok_and(|exit| exit.success()) {
                    return request
                        .cancel(
                            self,
                            runtime,
                            "Claude Code setup cancelled. No prompt was sent.",
                        )
                        .await;
                }
            }
        }
        self.start_agent_in_workspace(runtime, cwd, request).await
    }

    pub(super) async fn start_agent_in_workspace(
        &mut self,
        runtime: &mut Runtime,
        cwd: PathBuf,
        request: Start,
    ) -> anyhow::Result<()> {
        if self.agent_manager.agents().kind() == crate::agent_backend::ids::BackendKind::Omp {
            return self.confirm_omp_start(runtime, cwd, request).await;
        }
        if self.agent_manager.agents().contract().get()
            != crate::agent_conversation::NATIVE_CODEX_CONTRACT
        {
            return request.dispatch(self, runtime, cwd).await;
        }
        let Ok(root) = cwd.canonicalize() else {
            return request
                .cancel(self, runtime, "Could not resolve the Codex workspace.")
                .await;
        };
        if self.preferences.trusts_native_codex(&root) {
            return request.dispatch(self, runtime, cwd).await;
        }
        if self.current_dialog.is_some() {
            return request
                .cancel(
                    self,
                    runtime,
                    "Close the current dialog and retry to confirm the Codex workspace.",
                )
                .await;
        }
        let id = uuid::Uuid::new_v4();
        let message = format!(
            "Allow native Codex in {:?}?\n\nCommands can run automatically and change files outside Red undo. Codex may remember trust for the whole Git repository, including other worktrees.\n\nFor editor-only tools, restart with -c agent.native_codex=false.",
            root
        );
        let answer = |allow| Action::ConfirmCodexWorkspace { id, allow };
        let dialog = Confirmation::new_choices(
            self,
            "Trust this workspace?",
            &message,
            vec![
                ConfirmationChoice::new("Cancel", Some('n'), answer(false)),
                ConfirmationChoice::new("Trust workspace", None, answer(true)),
            ],
            0,
            0,
        );
        self.pending_native_start = Some(PendingStart {
            id,
            root,
            cwd,
            request,
        });
        self.current_dialog = Some(Box::new(dialog));
        Ok(())
    }

    pub(super) async fn confirm_codex_workspace(
        &mut self,
        runtime: &mut Runtime,
        id: uuid::Uuid,
        allow: bool,
    ) -> anyhow::Result<()> {
        let Some(pending) = self.pending_native_start.take_if(|p| p.id == id) else {
            return Ok(());
        };
        if !allow || pending.cwd.canonicalize().as_ref().ok() != Some(&pending.root) {
            return pending
                .request
                .cancel(self, runtime, "Native Codex cancelled. No prompt was sent.")
                .await;
        }
        if self
            .preferences
            .trust_native_codex(pending.root.clone())
            .is_err()
        {
            self.set_routine_warning(Some(
                "Workspace trust applies only to this Red session. Could not save preferences."
                    .into(),
            ));
        }
        pending.request.dispatch(self, runtime, pending.cwd).await
    }

    async fn confirm_omp_start(
        &mut self,
        runtime: &mut Runtime,
        cwd: PathBuf,
        request: Start,
    ) -> anyhow::Result<()> {
        let Ok(root) = cwd.canonicalize() else {
            return request
                .cancel(self, runtime, "Could not resolve the oh-my-pi workspace.")
                .await;
        };
        if self.preferences.trusts_omp(&root) {
            return request.dispatch(self, runtime, cwd).await;
        }
        if self.current_dialog.is_some() {
            return request
                .cancel(
                    self,
                    runtime,
                    "Close the current dialog and retry to confirm the oh-my-pi workspace.",
                )
                .await;
        }
        let id = uuid::Uuid::new_v4();
        let message = format!(
            "Allow oh-my-pi in {root:?}?\n\nNative tools follow your oh-my-pi approval settings. The default, yolo, runs commands without asking and can change files outside Red undo. Red's editor tools stay allowed.\n\noh-my-pi is not started with this project's configuration until you accept."
        );
        let answer = |allow| Action::ConfirmOmpWorkspace { id, allow };
        let dialog = Confirmation::new_choices(
            self,
            "Trust this workspace?",
            &message,
            vec![
                ConfirmationChoice::new("Cancel", Some('n'), answer(false)),
                ConfirmationChoice::new("Trust workspace", None, answer(true)),
            ],
            0,
            0,
        );
        self.pending_native_start = Some(PendingStart {
            id,
            root,
            cwd,
            request,
        });
        self.current_dialog = Some(Box::new(dialog));
        Ok(())
    }

    pub(super) async fn confirm_omp_workspace(
        &mut self,
        runtime: &mut Runtime,
        id: uuid::Uuid,
        allow: bool,
    ) -> anyhow::Result<()> {
        let Some(pending) = self.pending_native_start.take_if(|p| p.id == id) else {
            return Ok(());
        };
        if !allow || pending.cwd.canonicalize().as_ref().ok() != Some(&pending.root) {
            return pending
                .request
                .cancel(self, runtime, "oh-my-pi cancelled. No prompt was sent.")
                .await;
        }
        if self.preferences.trust_omp(pending.root.clone()).is_err() {
            self.set_routine_warning(Some(
                "Workspace trust applies only to this Red session. Could not save preferences."
                    .into(),
            ));
        }
        pending.request.dispatch(self, runtime, pending.cwd).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor() -> Editor {
        let mut config = crate::config::Config::default();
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
                .confirm_codex_workspace(&mut runtime, uuid::Uuid::new_v4(), true)
                .await
                .unwrap();
            assert!(!editor.preferences.trusts_native_codex(&cwd));
            editor
                .confirm_codex_workspace(&mut runtime, id, false)
                .await
                .unwrap();
            assert!(editor.pending_native_start.is_none());
            editor
                .confirm_codex_workspace(&mut runtime, id, true)
                .await
                .unwrap();
            assert!(!editor.preferences.trusts_native_codex(&cwd));
        }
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
            .confirm_codex_workspace(&mut runtime, id, true)
            .await
            .unwrap();
        let saved = crate::preferences::PreferencesStore::load(path);
        assert!(saved.trusts_native_codex(&cwd));
        assert!(!saved.trusts_native_codex(cwd.parent().unwrap()));
        assert!(!saved.trusts_native_codex(&cwd.join("other")));
        editor
            .start_agent_in_workspace(&mut runtime, cwd, Start::New)
            .await
            .unwrap();
        assert!(editor.pending_native_start.is_none());
    }

    fn omp_editor() -> Editor {
        let mut config = crate::config::Config::default();
        config.agent.backend = crate::agent_backend::ids::BackendKind::Omp;
        config.agent.omp_command = Some("/missing/test-omp".into());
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
    async fn omp_starts_and_resumes_require_a_separate_workspace_confirmation() {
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
            let mut editor = omp_editor();
            let mut runtime = Runtime::new();
            editor
                .start_agent_in_workspace(&mut runtime, cwd.clone(), request)
                .await
                .unwrap();
            let id = editor.pending_native_start.as_ref().unwrap().id;
            assert!(!editor.agent_manager.is_running());
            editor
                .confirm_omp_workspace(&mut runtime, id, false)
                .await
                .unwrap();
            assert!(editor.pending_native_start.is_none());
            assert!(!editor.preferences.trusts_omp(&cwd));
            assert!(!editor.preferences.trusts_native_codex(&cwd));
            assert!(!editor.agent_manager.is_running());
        }

        let path = cwd.join("preferences.json");
        let mut editor = omp_editor();
        editor.preferences = crate::preferences::PreferencesStore::load(&path);
        let mut runtime = Runtime::new();
        editor
            .start_agent_in_workspace(&mut runtime, cwd.clone(), Start::New)
            .await
            .unwrap();
        let id = editor.pending_native_start.as_ref().unwrap().id;
        editor.current_dialog = None;
        editor
            .confirm_omp_workspace(&mut runtime, id, true)
            .await
            .unwrap();
        let saved = crate::preferences::PreferencesStore::load(&path);
        assert!(saved.trusts_omp(&cwd));
        assert!(!saved.trusts_native_codex(&cwd));
        editor
            .start_agent_in_workspace(
                &mut runtime,
                cwd,
                Start::Resume("55555555-5555-4555-8555-555555555555".into()),
            )
            .await
            .unwrap();
        assert!(editor.pending_native_start.is_none());
    }
}
