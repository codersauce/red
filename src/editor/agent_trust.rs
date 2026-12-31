//! Asks the user before an agent works in a folder for the first time.
//! The model picker can start a worker without starting a thread.
use super::*;
use crate::{
    agent_backend::ids::BackendKind,
    preferences::TrustedFolders,
    ui::{Confirmation, ConfirmationChoice},
};

pub(super) struct PendingStart {
    id: uuid::Uuid,
    folders: TrustedFolders,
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

/// Who asks the user before an agent works in a folder.
enum WorkspaceTrust {
    /// Red asks once for each folder and remembers the answer.
    Red(TrustQuestion),
    /// The agent asks on its own screen, which this command opens if there is still
    /// something to ask. Its backend has to refuse a folder without an answer.
    Agent(fn(&crate::config::AgentConfig, &Path) -> Option<std::process::Command>),
    /// Nobody, because the agent has only Red's editor tools.
    EditorToolsOnly,
}

struct TrustQuestion {
    folders: TrustedFolders,
    /// What the question calls the agent.
    subject: &'static str,
    /// What the user has to know before they accept.
    risks: &'static str,
    /// Whether the agent reads the settings of the folder as soon as it starts, so
    /// that even its list of models has to wait for the answer.
    before_models: bool,
}

impl Editor {
    /// Every agent needs an answer here. A new one does not compile without it.
    fn workspace_trust(&self) -> WorkspaceTrust {
        let agents = self.agent_manager.agents();
        match agents.kind() {
            BackendKind::Codex
                if agents.contract().get() == crate::agent_conversation::NATIVE_CODEX_CONTRACT =>
            {
                WorkspaceTrust::Red(TrustQuestion {
                    folders: TrustedFolders::NativeCodex,
                    subject: "native Codex",
                    risks: "Commands can run automatically and change files outside Red undo. Codex may remember trust for the whole Git repository, including other worktrees.\n\nFor editor-only tools, restart with -c agent.native_codex=false.",
                    before_models: false,
                })
            }
            BackendKind::Codex => WorkspaceTrust::EditorToolsOnly,
            BackendKind::Claude => WorkspaceTrust::Agent(crate::claude::launch::trust_command),
            BackendKind::Omp => WorkspaceTrust::Red(TrustQuestion {
                folders: TrustedFolders::Omp,
                subject: "oh-my-pi",
                risks: "Native tools follow your oh-my-pi approval settings. The default, yolo, runs commands without asking and can change files outside Red undo. Red's editor tools stay allowed.\n\noh-my-pi is not started with this project's configuration until you accept.",
                before_models: true,
            }),
        }
    }

    /// Whether the agent may not even list its models in this folder yet.
    pub(super) fn models_wait_for_trust(&self, cwd: &Path) -> bool {
        match self.workspace_trust() {
            WorkspaceTrust::Red(question) if question.before_models => {
                cwd.canonicalize().map_or(true, |root| {
                    !self.preferences.trusts(question.folders, &root)
                })
            }
            _ => false,
        }
    }

    pub(super) async fn start_interactive_agent(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
        cwd: PathBuf,
        request: Start,
    ) -> anyhow::Result<()> {
        if let (true, WorkspaceTrust::Agent(ask)) = (self.terminal_active, self.workspace_trust()) {
            if let Some(mut command) = ask(&self.config.agent, &cwd) {
                // Let the agent render its own first-run UI on the real terminal.
                // Never send the user's prompt or answer on their behalf.
                self.cleanup()?;
                let status = command.status();
                self.reenter_terminal(buffer)?;
                if !status.is_ok_and(|exit| exit.success()) {
                    let name = self.agent_manager.agents().kind().name();
                    let message = format!("{name} setup cancelled. No prompt was sent.");
                    return request.cancel(self, runtime, &message).await;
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
        let question = match self.workspace_trust() {
            WorkspaceTrust::Red(question) => question,
            WorkspaceTrust::Agent(_) | WorkspaceTrust::EditorToolsOnly => {
                return request.dispatch(self, runtime, cwd).await;
            }
        };
        let name = self.agent_manager.agents().kind().name();
        let Ok(root) = cwd.canonicalize() else {
            let message = format!("Could not resolve the {name} workspace.");
            return request.cancel(self, runtime, &message).await;
        };
        if self.preferences.trusts(question.folders, &root) {
            return request.dispatch(self, runtime, cwd).await;
        }
        if self.current_dialog.is_some() {
            let message =
                format!("Close the current dialog and retry to confirm the {name} workspace.");
            return request.cancel(self, runtime, &message).await;
        }
        let id = uuid::Uuid::new_v4();
        let message = format!(
            "Allow {} in {root:?}?\n\n{}",
            question.subject, question.risks
        );
        let answer = |allow| Action::ConfirmAgentWorkspace { id, allow };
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
        self.pending_agent_start = Some(PendingStart {
            id,
            folders: question.folders,
            root,
            cwd,
            request,
        });
        self.current_dialog = Some(Box::new(dialog));
        Ok(())
    }

    pub(super) async fn confirm_agent_workspace(
        &mut self,
        runtime: &mut Runtime,
        id: uuid::Uuid,
        allow: bool,
    ) -> anyhow::Result<()> {
        let Some(pending) = self.pending_agent_start.take_if(|p| p.id == id) else {
            return Ok(());
        };
        if !allow || pending.cwd.canonicalize().as_ref().ok() != Some(&pending.root) {
            let name = self.agent_manager.agents().kind().name();
            let message = format!("{name} cancelled. No prompt was sent.");
            return pending.request.cancel(self, runtime, &message).await;
        }
        if self
            .preferences
            .trust(pending.folders, pending.root)
            .is_err()
        {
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

    fn editor_for(backend: BackendKind, native_codex: bool) -> Editor {
        let mut config = crate::config::Config::default();
        config.agent.backend = backend;
        config.agent.native_codex = native_codex;
        config.agent.command = Some("/missing/test-codex".into());
        config.agent.claude_command = Some("/missing/test-claude".into());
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

    fn editor() -> Editor {
        editor_for(BackendKind::Codex, true)
    }

    fn omp_editor() -> Editor {
        editor_for(BackendKind::Omp, true)
    }

    #[test]
    fn each_agent_says_who_asks_for_trust_and_whether_its_models_wait() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().canonicalize().unwrap();
        let mut asks = Vec::new();
        for (backend, native_codex) in [
            (BackendKind::Codex, true),
            (BackendKind::Codex, false),
            (BackendKind::Claude, true),
            (BackendKind::Omp, true),
        ] {
            let mut editor = editor_for(backend, native_codex);
            let who = match editor.workspace_trust() {
                WorkspaceTrust::Red(question) => {
                    let waits = editor.models_wait_for_trust(&cwd);
                    editor
                        .preferences
                        .trust(question.folders, cwd.clone())
                        .unwrap();
                    assert!(!editor.models_wait_for_trust(&cwd));
                    assert_eq!(
                        editor.models_wait_for_trust(cwd.parent().unwrap()),
                        waits,
                        "trust in a folder says nothing about its parent"
                    );
                    if waits {
                        "Red, before the models"
                    } else {
                        "Red"
                    }
                }
                WorkspaceTrust::Agent(_) => "the agent",
                WorkspaceTrust::EditorToolsOnly => "nobody",
            };
            asks.push(who);
        }
        assert_eq!(
            asks,
            ["Red", "nobody", "the agent", "Red, before the models"]
        );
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
            let id = editor.pending_agent_start.as_ref().unwrap().id;
            assert!(!editor.agent_manager.is_running());
            editor
                .confirm_agent_workspace(&mut runtime, uuid::Uuid::new_v4(), true)
                .await
                .unwrap();
            assert!(!editor.preferences.trusts(TrustedFolders::NativeCodex, &cwd));
            editor
                .confirm_agent_workspace(&mut runtime, id, false)
                .await
                .unwrap();
            assert!(editor.pending_agent_start.is_none());
            editor
                .confirm_agent_workspace(&mut runtime, id, true)
                .await
                .unwrap();
            assert!(!editor.preferences.trusts(TrustedFolders::NativeCodex, &cwd));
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
        let id = editor.pending_agent_start.as_ref().unwrap().id;
        editor.current_dialog = None;
        editor
            .confirm_agent_workspace(&mut runtime, id, true)
            .await
            .unwrap();
        let saved = crate::preferences::PreferencesStore::load(path);
        assert!(saved.trusts(TrustedFolders::NativeCodex, &cwd));
        assert!(!saved.trusts(TrustedFolders::NativeCodex, cwd.parent().unwrap()));
        assert!(!saved.trusts(TrustedFolders::NativeCodex, &cwd.join("other")));
        editor
            .start_agent_in_workspace(&mut runtime, cwd, Start::New)
            .await
            .unwrap();
        assert!(editor.pending_agent_start.is_none());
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
            let id = editor.pending_agent_start.as_ref().unwrap().id;
            assert!(!editor.agent_manager.is_running());
            editor
                .confirm_agent_workspace(&mut runtime, id, false)
                .await
                .unwrap();
            assert!(editor.pending_agent_start.is_none());
            assert!(!editor.preferences.trusts(TrustedFolders::Omp, &cwd));
            assert!(!editor.preferences.trusts(TrustedFolders::NativeCodex, &cwd));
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
        let id = editor.pending_agent_start.as_ref().unwrap().id;
        editor.current_dialog = None;
        editor
            .confirm_agent_workspace(&mut runtime, id, true)
            .await
            .unwrap();
        let saved = crate::preferences::PreferencesStore::load(&path);
        assert!(saved.trusts(TrustedFolders::Omp, &cwd));
        assert!(!saved.trusts(TrustedFolders::NativeCodex, &cwd));
        editor
            .start_agent_in_workspace(
                &mut runtime,
                cwd,
                Start::Resume("55555555-5555-4555-8555-555555555555".into()),
            )
            .await
            .unwrap();
        assert!(editor.pending_agent_start.is_none());
    }
}
