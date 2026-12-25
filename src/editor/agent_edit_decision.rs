//! Asking the user before an agent edit lands in a buffer with unsaved changes.
//!
//! A successful agent write used to save the whole buffer, so the user's work in
//! progress reached disk without their say. Now a write to a buffer the user has
//! changed waits while Red asks: apply and keep the buffer unsaved (the default),
//! apply and save everything, or don't apply. The answer is remembered for that
//! conversation and open buffer until its next save, so a multi-edit turn asks once.
//!
//! The dialog may appear while the user is typing, so it waits for a pause in input,
//! ignores keys for a moment after it opens, and only "keep unsaved" is on Enter.

use super::*;
use crate::{
    agent_tools::terminal::TerminalAccess,
    ui::{Confirmation, ConfirmationChoice},
};

/// Input pause before the question may interrupt the user.
pub(super) const TYPING_PAUSE: Duration = Duration::from_millis(700);

pub(super) const APPROVAL_TITLE: &str = "Agent approval";
const BUFFER_CHANGED: &str = "the buffer awaiting approval was closed or renamed";

#[derive(Clone, Copy)]
pub(super) struct AgentEditAnswer {
    buffer_id: BufferId,
    save_generation: u64,
    choice: AgentUnsavedChoice,
}

impl AgentEditAnswer {
    fn matches(self, buffer: &Buffer) -> bool {
        self.buffer_id == buffer.id() && self.save_generation == buffer.save_generation()
    }
}

/// The caller and any explicit answer for this write, scoped to its dispatch.
pub(super) struct AgentWrite<'a> {
    pub session_id: &'a str,
    pub reply: &'a EditorToolReply,
    pub answer: Option<AgentEditAnswer>,
}

/// An agent write held until the user answers.
pub(super) struct PendingAgentEditDecision {
    tool: PendingEditorTool,
    path: PathBuf,
    buffer_id: BufferId,
    title: String,
    shown: bool,
}

#[derive(Default)]
pub(super) struct AgentEditDecisions {
    choices: HashMap<(String, PathBuf), AgentEditAnswer>,
    pending: Option<PendingAgentEditDecision>,
    approval: Option<(uuid::Uuid, PendingEditorTool)>,
}

impl AgentEditDecisions {
    fn remembered(
        &self,
        session_id: &str,
        path: &Path,
        buffer: &Buffer,
    ) -> Option<AgentUnsavedChoice> {
        self.choices
            .get(&(session_id.to_string(), path.to_path_buf()))
            .filter(|answer| answer.matches(buffer))
            .map(|answer| answer.choice)
    }

    pub(super) fn is_waiting(&self) -> bool {
        self.pending.is_some() || self.approval.is_some()
    }
}

impl Editor {
    pub(super) fn hold_native_approval(&mut self, tool: PendingEditorTool) {
        self.agent_edit_decisions.approval = Some((uuid::Uuid::new_v4(), tool));
    }

    pub(super) fn answer_native_approval(&mut self, id: uuid::Uuid, accept: bool) {
        if let Some((_, tool)) = self
            .agent_edit_decisions
            .approval
            .take_if(|(current, _)| *current == id)
        {
            let accept = accept
                && self
                    .agent_manager
                    .tool_is_live(&tool.request, &tool.response);
            if accept {
                self.agent_command_approved(tool.request.session_id.as_str());
            }
            let _ = tool.response.send(Ok(json!({"approved": accept})));
        }
    }

    pub(super) fn answer_terminal_request(
        &mut self,
        id: uuid::Uuid,
        access: Option<TerminalAccess>,
    ) {
        let held = &mut self.agent_edit_decisions.approval;
        let Some((_, tool)) = held.take_if(|(current, _)| *current == id) else {
            return;
        };
        let EditorToolCall::RequestTerminal { terminal, .. } = &tool.request.call else {
            return;
        };
        let is_live = self
            .agent_manager
            .tool_is_live(&tool.request, &tool.response);
        let access = access.filter(|_| is_live);
        let session = tool.request.session_id.as_str();
        let answer = self.answer_own_terminal(session, terminal, access);
        let _ = tool.response.send(answer);
    }

    fn service_native_approval(&mut self, buffer: &mut RenderBuffer) -> anyhow::Result<()> {
        let Some((id, tool)) = self.agent_edit_decisions.approval.as_ref() else {
            return Ok(());
        };
        if !self
            .agent_manager
            .tool_is_live(&tool.request, &tool.response)
        {
            let id = *id;
            if matches!(tool.request.call, EditorToolCall::RequestTerminal { .. }) {
                // Nobody waits for the answer, so it is not one to remember.
                self.agent_edit_decisions.approval = None;
            } else {
                self.answer_native_approval(id, false);
            }
            if self
                .current_dialog
                .as_ref()
                .is_some_and(|d| d.shortcut_context() == APPROVAL_TITLE)
            {
                self.current_dialog = None;
                self.render(buffer)?;
            }
            return Ok(());
        }
        if self.current_dialog.is_some()
            || self
                .last_user_input_at
                .is_some_and(|at| at.elapsed() < TYPING_PAUSE)
        {
            return Ok(());
        }
        if let EditorToolCall::RequestTerminal { terminal, access } = &tool.request.call {
            match self.own_terminal_dialog(*id, terminal, *access) {
                Some(dialog) => self.current_dialog = Some(Box::new(dialog)),
                // The user closed it before the question came up.
                None => {
                    let id = *id;
                    self.answer_terminal_request(id, None);
                }
            }
            return self.render(buffer);
        }
        let EditorToolCall::ApproveNative {
            message,
            command,
            lasting,
        } = &tool.request.call
        else {
            return Ok(());
        };
        let (question, detail) = message.split_once('\n').unwrap_or((message, ""));
        let (message, shown) = match command {
            Some(command) => {
                let start = question.graphemes(true).count() + 2;
                let command = format!("$ {command}");
                let end = start + command.graphemes(true).count();
                (
                    format!("{question}\n\n{command}\n\n{detail}"),
                    Some(start..end),
                )
            }
            None => (message.clone(), None),
        };
        let action = |accept| Action::AgentNativeApproval { id: *id, accept };
        let dialog = Confirmation::new_choices(
            self,
            APPROVAL_TITLE,
            message,
            vec![
                ConfirmationChoice::new("Decline", Some('n'), action(false)),
                ConfirmationChoice::new(
                    if *lasting { "Allow" } else { "Allow once" },
                    None,
                    action(true),
                ),
            ],
            0,
            0,
        )
        .with_emphasis(shown)
        .must_be_read();
        self.current_dialog = Some(Box::new(dialog));
        self.render(buffer)
    }

    /// Records that the user typed, so an unprompted question can wait for a pause.
    pub(super) fn note_user_input(&mut self) {
        self.last_user_input_at = Some(Instant::now());
    }

    /// How an agent write to the current buffer treats the user's unsaved changes.
    /// A clean buffer is saved as before; a dirty one keeps them unsaved unless the
    /// user chose otherwise for this conversation and file.
    pub(super) fn agent_unsaved_choice(
        &self,
        write: &AgentWrite<'_>,
        path: &Path,
    ) -> anyhow::Result<AgentUnsavedChoice> {
        let buffer = self.current_buffer();
        if let Some(answer) = write.answer {
            anyhow::ensure!(answer.matches(buffer), BUFFER_CHANGED);
            return Ok(answer.choice);
        }
        if !buffer.is_dirty() {
            return Ok(AgentUnsavedChoice::SaveAll);
        }
        Ok(self
            .agent_edit_decisions
            .remembered(write.session_id, path, buffer)
            .unwrap_or(AgentUnsavedChoice::KeepUnsaved))
    }

    /// Keep the explicit decision while the request and the unsaved buffer are current.
    pub(super) fn remember_agent_edit_answer(&mut self, write: &AgentWrite<'_>, path: &Path) {
        if let Some(answer) = write.answer {
            if !write.reply.is_expired() && answer.matches(self.current_buffer()) {
                self.agent_edit_decisions
                    .choices
                    .insert((write.session_id.to_owned(), path.to_owned()), answer);
            }
        }
    }

    /// Returns the target of an agent write that must wait for the user: its buffer
    /// is open with unsaved changes, the write would apply cleanly and keep them, and
    /// there is no remembered answer. Writes that will fail anyway are not held.
    pub(super) fn agent_write_needing_decision(
        &self,
        request: &EditorToolRequest,
    ) -> Option<(PathBuf, BufferId)> {
        let (path, expected_revision) = match &request.call {
            EditorToolCall::WriteFile {
                path,
                expected_revision,
                ..
            }
            | EditorToolCall::ApplyEdits {
                path,
                expected_revision,
                ..
            } => (path, *expected_revision),
            _ => return None,
        };
        let root = self.agent_manager.root()?;
        let path = resolve_agent_tool_path_with_policy(
            root,
            path,
            self.config.agent.allow_sensitive_paths,
        )
        .ok()?;
        let path = normalized_file_path(&path.to_string_lossy()).ok()?;
        let buffer = self.buffer_manager.get(self.file_buffer_index(&path)?)?;
        if !buffer.is_dirty() || !agent_revision_matches(buffer, expected_revision) {
            return None;
        }
        let proposed = match &request.call {
            EditorToolCall::WriteFile { content, .. } => content.clone(),
            EditorToolCall::ApplyEdits { edits, .. } => {
                crate::agent_tools::apply_text_edits(&buffer.contents(), edits).ok()?
            }
            _ => return None,
        };
        if proposed == buffer.contents() || !buffer.preserves_unsaved_edits(&proposed) {
            return None;
        }
        self.agent_edit_decisions
            .remembered(request.session_id.as_str(), &path, buffer)
            .is_none()
            .then_some((path, buffer.id()))
    }

    /// Holds an agent write until the user answers.
    pub(super) fn hold_agent_write_for_decision(
        &mut self,
        tool: PendingEditorTool,
        path: PathBuf,
        buffer_id: BufferId,
    ) {
        let name = self
            .agent_manager
            .root()
            .and_then(|root| path.strip_prefix(root).ok())
            .unwrap_or(&path)
            .display()
            .to_string();
        self.agent_edit_decisions.pending = Some(PendingAgentEditDecision {
            tool,
            title: format!("Unsaved changes in {name}"),
            path,
            buffer_id,
            shown: false,
        });
    }

    /// Return the original buffer's current save generation, or retire the question.
    fn pending_agent_edit_generation(&mut self) -> Option<u64> {
        let pending = self.agent_edit_decisions.pending.as_ref()?;
        if !self
            .agent_manager
            .tool_is_live(&pending.tool.request, &pending.tool.response)
        {
            self.abandon_agent_edit_decision(None, "the tool call ended");
            return None;
        }
        let buffer = self.buffer_manager.iter().find(|buffer| {
            buffer.id() == pending.buffer_id
                && buffer
                    .file
                    .as_ref()
                    .is_some_and(|path| same_file_path(Path::new(path), &pending.path))
        });
        if let Some(buffer) = buffer {
            return Some(buffer.save_generation());
        }
        self.abandon_agent_edit_decision(None, BUFFER_CHANGED);
        None
    }

    /// Opens the question once the user pauses, and lets go of a held write whose
    /// tool call already timed out or was cancelled.
    pub(super) fn service_agent_edit_decision(
        &mut self,
        render_buffer: &mut RenderBuffer,
    ) -> anyhow::Result<()> {
        if self.agent_edit_decisions.approval.is_some() {
            return self.service_native_approval(render_buffer);
        }
        let ours_open = self.agent_decision_dialog_open();
        if self.pending_agent_edit_generation().is_none() {
            if ours_open {
                self.render(render_buffer)?;
            }
            return Ok(());
        }
        let Some(pending) = self.agent_edit_decisions.pending.as_mut() else {
            return Ok(());
        };
        // Another dialog replaced ours; ask again when it closes.
        pending.shown &= ours_open;
        let paused = self
            .last_user_input_at
            .is_none_or(|at| at.elapsed() >= TYPING_PAUSE);
        if pending.shown || self.current_dialog.is_some() || !paused {
            return Ok(());
        }
        pending.shown = true;
        let title = pending.title.clone();
        let name = title.trim_start_matches("Unsaved changes in ").to_string();
        let message = format!(
            "The agent wants to edit {name}, which has changes you haven't saved. Your changes stay in the buffer either way.\n\nRed remembers your answer for this file until you save it."
        );
        let choice = |choice| Action::AgentUnsavedEditChoice(choice);
        let dialog = Confirmation::new_choices(
            self,
            title,
            message,
            vec![
                ConfirmationChoice::new(
                    "Apply, keep unsaved",
                    Some('u'),
                    choice(AgentUnsavedChoice::KeepUnsaved),
                ),
                ConfirmationChoice::new(
                    "Apply and save",
                    None,
                    choice(AgentUnsavedChoice::SaveAll),
                ),
                ConfirmationChoice::new(
                    "Don't apply",
                    Some('n'),
                    choice(AgentUnsavedChoice::Decline),
                ),
            ],
            /*selected*/ 0,
            /*cancel*/ 2,
        );
        self.current_dialog = Some(Box::new(dialog));
        self.render(render_buffer)
    }

    fn agent_decision_dialog_open(&self) -> bool {
        let Some(pending) = self.agent_edit_decisions.pending.as_ref() else {
            return false;
        };
        self.current_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.shortcut_context() == pending.title)
    }

    /// Applies the user's answer to the held write and runs it.
    pub(super) async fn resolve_agent_edit_decision(
        &mut self,
        choice: AgentUnsavedChoice,
        render_buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let Some(save_generation) = self.pending_agent_edit_generation() else {
            return Ok(());
        };
        let Some(pending) = self.agent_edit_decisions.pending.take() else {
            return Ok(());
        };
        let answer = AgentEditAnswer {
            buffer_id: pending.buffer_id,
            save_generation,
            choice,
        };
        let result = self
            .run_staged_agent_tool(pending.tool, Some(answer), render_buffer, runtime)
            .await;
        // Report what happened, not what was chosen: the write can still fail, for
        // example when the buffer changed meanwhile or the save is refused.
        let error = |result: &Value| {
            result["error"]
                .as_str()
                .unwrap_or("unknown error")
                .to_string()
        };
        match result {
            Ok(result) if result["declined"] == true => {
                self.set_quiet_message(Some("Agent edit not applied".to_string()));
            }
            Ok(result) if result["applied"] != true => self
                .set_routine_warning(Some(format!("Agent edit not applied: {}", error(&result)))),
            Ok(result) if result["saved"] == true => {
                self.set_quiet_message(Some("Agent edit applied and saved".to_string()));
            }
            Ok(result) if choice == AgentUnsavedChoice::SaveAll => {
                if let Some(id) = self
                    .file_buffer_index(&pending.path)
                    .map(|index| self.buffer_manager[index].id())
                {
                    self.report_issue(format!("save:{}", id.as_u64()), format!("Agent edits in {} were not saved: {}. Open that buffer and retry :w, use :saveas <file>, or deliberately discard it.", pending.path.display(), error(&result)));
                }
                self.set_routine_warning(Some(format!(
                    "Agent edit applied, but saving failed: {}",
                    error(&result)
                )));
            }
            Ok(_) => {
                self.set_quiet_message(Some("Agent edit applied; buffer left unsaved".to_string()));
            }
            Err(error) => {
                self.set_routine_warning(Some(format!("Agent edit not applied: {error}")));
            }
        }
        Ok(())
    }

    /// Drops a held write, answering its tool call. With a session, only that
    /// session's write is dropped.
    pub(super) fn abandon_agent_edit_decision(&mut self, session_id: Option<&str>, reason: &str) {
        if session_id.is_some_and(|session_id| {
            self.agent_edit_decisions
                .pending
                .as_ref()
                .is_some_and(|pending| pending.tool.request.session_id.as_str() != session_id)
        }) {
            return;
        }
        let ours_open = self.agent_decision_dialog_open();
        let Some(pending) = self.agent_edit_decisions.pending.take() else {
            return;
        };
        if ours_open {
            self.current_dialog = None;
        }
        let _ = pending.tool.response.send(Err(format!(
            "edit not applied: {reason} before the user decided about unsaved changes"
        )));
    }

    /// Forgets remembered answers for a conversation that ended.
    pub(super) fn forget_agent_edit_choices(&mut self, session_id: &str) {
        self.agent_edit_decisions
            .choices
            .retain(|(session, _), _| session != session_id);
    }
}
