//! Private receipts for the bundled pane. Only the editor can issue file
//! links. Neither model text nor a successful provider response is a receipt.

use std::path::Path;

use serde::Serialize;
use serde_json::json;

use super::{Editor, Runtime};
use crate::{agent_tools::presentation, editing::LineHunk};

/// Line counts describe one applied edit. Locations refer to the resulting
/// revision, including the nearest surviving line for a deletion at EOF.
#[derive(Serialize)]
pub(super) struct FileChange {
    path: String,
    label: String,
    added: usize,
    removed: usize,
    lines: Vec<usize>,
    created: bool,
    saved: bool,
}

impl FileChange {
    pub(super) fn new(
        root: &Path,
        path: &Path,
        created: bool,
        saved: bool,
        hunks: &[LineHunk],
        line_count: usize,
    ) -> Self {
        let path = path.to_string_lossy().into_owned();
        let mut lines: Vec<_> = hunks
            .iter()
            .take(64)
            .map(|h| h.new_lines.start.min(line_count.saturating_sub(1)))
            .collect();
        // Creating an empty file has no text hunk.
        if lines.is_empty() {
            lines.push(0);
        }
        Self {
            label: presentation::compact_path(&presentation::label(&path, 2048), root),
            path,
            added: hunks.iter().map(|h| h.new_lines.len()).sum(),
            removed: hunks.iter().map(|h| h.old_lines.len()).sum(),
            lines,
            created,
            saved,
        }
    }
}

impl Editor {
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
    use crate::editing::line_hunks;

    #[test]
    fn review_counts_replacements_and_links_eof_deletions_to_a_surviving_line() {
        let hunks = line_hunks("old\nkeep\nremove", "new\nkeep\n");
        let change = FileChange::new(
            Path::new("/project"),
            Path::new("/project/src/main.rs"),
            false,
            false,
            &hunks,
            2,
        );
        assert_eq!(change.label, "src/main.rs");
        assert_eq!((change.added, change.removed), (1, 2));
        assert_eq!(change.lines, [0, 1]);
    }
}
