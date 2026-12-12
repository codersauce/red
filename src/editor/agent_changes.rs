//! Private receipts for the bundled pane. Only the editor can issue file
//! links. Neither model text nor a successful provider response is a receipt.

use std::path::Path;

use serde::Serialize;
use serde_json::json;

use super::{edit_history::EditPreview, Editor, Runtime};
use crate::{agent_tools::presentation, buffer::Buffer, editing::LineHunk};

/// Derive changed ranges and the history preview from the same comparison.
/// The full texts only survive the write for an active inline handoff.
pub(super) struct AgentEdit {
    before: String,
    after: String,
    pub(super) hunks: Vec<LineHunk>,
    preview: EditPreview,
}

impl AgentEdit {
    pub(super) fn new(before: String, after: String) -> Self {
        let diff = crate::editing::line_diff(&before, &after);
        let hunks = crate::editing::hunks_from_diff(&diff);
        let preview = EditPreview::new(&diff);
        Self {
            before,
            after,
            hunks,
            preview,
        }
    }
}

pub(super) enum Source {
    Write { created: bool, saved: bool },
    Rename,
}

/// Line counts describe one applied edit. Locations refer to the resulting
/// revision, including the nearest surviving line for a deletion at EOF.
#[derive(Serialize)]
pub(super) struct FileChange {
    path: String,
    label: String,
    pub(super) added: usize,
    pub(super) removed: usize,
    pub(super) lines: Vec<usize>,
    pub(super) created: bool,
    pub(super) saved: bool,
}

impl FileChange {
    fn new(
        root: &Path,
        path: &Path,
        created: bool,
        saved: bool,
        edit: &AgentEdit,
        buffer: &Buffer,
    ) -> Self {
        let path = path.to_string_lossy().into_owned();
        let last = buffer.last_navigable_line();
        let mut lines: Vec<_> = edit
            .hunks
            .iter()
            .take(64)
            .map(|h| h.new_lines.start.min(last))
            .collect();
        // Creating an empty file has no text hunk.
        if lines.is_empty() {
            lines.push(0);
        }
        Self {
            label: presentation::compact_path(&presentation::label(&path, 2048), root),
            path,
            added: edit.preview.stat.added,
            removed: edit.preview.stat.removed,
            lines,
            created,
            saved,
        }
    }
}

impl Editor {
    /// Finish each file synchronously. A rename publishes its entire batch
    /// after restoring the user's view and never takes over Follow.
    pub(super) fn record_agent_edit(
        &mut self,
        root: &Path,
        session: &str,
        path: &Path,
        edit: AgentEdit,
        source: Source,
        transaction: Option<String>,
    ) -> FileChange {
        let (created, saved) = match source {
            Source::Write { created, saved } => (created, saved),
            Source::Rename => (false, false),
        };
        let change = FileChange::new(root, path, created, saved, &edit, self.current_buffer());
        if matches!(source, Source::Write { .. }) {
            self.agent_edit_effect(path, &change, &edit.hunks);
        }
        if let Some(id) = transaction {
            self.edit_previews.insert(id.clone(), edit.preview);
            self.record_inline_agent_edit(session, path, created, || {
                crate::inline_history::InlineAgentEdit::new(edit.before, edit.after, id, saved)
            });
        }
        change
    }

    pub(super) async fn report_agent_changes(
        &mut self,
        runtime: &mut Runtime,
        session_id: &str,
        changes: &[FileChange],
    ) {
        let Some(turn_id) = self.agent_manager.turn_id(session_id) else {
            return;
        };
        // This is presentation only. An unavailable plugin must never turn
        // an applied write into a failed request the agent might retry.
        let payload = json!({"session_id": session_id, "turn_id": turn_id, "changes": changes});
        let _ = self
            .plugin_registry
            .notify_plugin(runtime, "agent", "agent:changes", payload)
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_counts_replacements_and_links_eof_deletions_to_a_surviving_line() {
        let edit = AgentEdit::new("old\nkeep\nremove".into(), "new\nkeep\n".into());
        let change = FileChange::new(
            Path::new("/project"),
            Path::new("/project/src/main.rs"),
            false,
            false,
            &edit,
            &Buffer::new(None, "new\nkeep\n".into()),
        );
        assert_eq!(change.label, "src/main.rs");
        assert_eq!((change.added, change.removed), (1, 2));
        assert_eq!(change.lines, [0, 1]);
    }

    #[test]
    fn review_opens_the_last_edited_line_with_or_without_a_final_newline() {
        for ending in ["", "\n", "\r\n"] {
            let after = format!("first\nlast{ending}");
            let buffer = Buffer::new(None, after.clone());
            let change = FileChange::new(
                Path::new("/project"),
                Path::new("/project/file"),
                false,
                true,
                &AgentEdit::new("first\nold".into(), after),
                &buffer,
            );
            assert_eq!(change.lines, [1], "ending {ending:?}");
        }
    }
}
