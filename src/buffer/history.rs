//! Document mutation through recorded replacements and branching history.

use super::Buffer;
use crate::undo::{
    AppliedTextEdit, CursorSnapshot, EditTransaction, HistoryDirection, RevertEdit, TextEdit,
    TextRange, UndoHistory,
};

pub(crate) struct ReplayedTransaction {
    pub transaction_id: String,
    pub cursor: CursorSnapshot,
    pub edits: Vec<AppliedTextEdit>,
}

impl Buffer {
    /// Records and applies one replacement inside an already-open undo transaction.
    ///
    /// Hosts remain responsible for anchor maintenance, dirty-state refresh after commit,
    /// external notifications, and repainting. Returning the concrete applied coordinates
    /// allows the main editor to update marks synchronously without duplicating mutation.
    pub(crate) fn apply_transactional_replacement(
        &mut self,
        range: TextRange,
        replacement: &str,
    ) -> Option<AppliedTextEdit> {
        self.replace_observing(range, replacement, |_, _, _| {})
    }

    /// Let another view track the exact preimage and replacement in mutation order.
    pub(crate) fn replace_observing(
        &mut self,
        range: TextRange,
        replacement: &str,
        observe: impl FnOnce(AppliedTextEdit, &str, &str),
    ) -> Option<AppliedTextEdit> {
        let start_char = self.position_to_char_idx(range.start);
        let end_char = self.position_to_char_idx(range.end);
        let previous = self.text_in_char_range(start_char, end_char);
        if previous == replacement {
            return None;
        }
        assert!(
            self.undo_history.is_transaction_active(),
            "editor content mutations must occur inside an edit transaction"
        );

        let edit = self.apply_replacement(start_char, end_char, replacement);
        observe(edit, &previous, replacement);
        self.undo_history
            .record_replace(range, edit.start_char, previous, replacement.to_string());
        Some(edit)
    }

    pub(crate) fn replay(&mut self, direction: HistoryDirection) -> Option<ReplayedTransaction> {
        self.replay_observing(direction, |_, _, _| {})
    }

    pub(crate) fn replay_observing(
        &mut self,
        direction: HistoryDirection,
        mut observe: impl FnMut(AppliedTextEdit, &str, &str),
    ) -> Option<ReplayedTransaction> {
        // Replay borrows the transaction's text while mutating the same document.
        let mut history = std::mem::take(&mut self.undo_history);
        let result = history.replay_with(direction, |transaction| {
            let (cursor, edits) = self.replay_edits(transaction, direction, &mut observe);
            ReplayedTransaction {
                transaction_id: transaction.id.clone(),
                cursor,
                edits,
            }
        });
        self.undo_history = history;
        self.refresh_dirty();
        result
    }

    fn replay_edits(
        &mut self,
        transaction: &EditTransaction,
        direction: HistoryDirection,
        observe: &mut impl FnMut(AppliedTextEdit, &str, &str),
    ) -> (CursorSnapshot, Vec<AppliedTextEdit>) {
        let mut edits = Vec::with_capacity(transaction.edits.len());
        let cursor = match direction {
            HistoryDirection::Undo => {
                for edit in transaction.edits.iter().rev() {
                    edits.push(self.replay_replacement(edit, direction, observe));
                }
                transaction.before_cursor
            }
            HistoryDirection::Redo => {
                for edit in &transaction.edits {
                    edits.push(self.replay_replacement(edit, direction, observe));
                }
                transaction.after_cursor
            }
        };
        (cursor, edits)
    }

    fn replay_replacement(
        &mut self,
        edit: &TextEdit,
        direction: HistoryDirection,
        observe: &mut impl FnMut(AppliedTextEdit, &str, &str),
    ) -> AppliedTextEdit {
        let TextEdit::Replace {
            start_char,
            old_text,
            new_text,
            ..
        } = edit;
        let (removed, inserted) = match direction {
            HistoryDirection::Undo => (new_text, old_text),
            HistoryDirection::Redo => (old_text, new_text),
        };
        // The recorded scalar offset also represents the interior of a
        // line ending temporarily joined by two edits in this transaction.
        let start = (*start_char).min(self.content.len_chars());
        let end = start
            .saturating_add(removed.chars().count())
            .min(self.content.len_chars());
        let applied = self.apply_replacement(start, end, inserted);
        observe(applied, removed, inserted);
        applied
    }

    fn apply_replacement(&mut self, start: usize, end: usize, text: &str) -> AppliedTextEdit {
        self.replace_char_range_raw(start, end, text);
        AppliedTextEdit {
            start_char: start,
            end_char: end,
            new_char_len: text.chars().count(),
        }
    }
}

impl UndoHistory {
    /// Prepares inverse edits when a committed transaction still matches the current text.
    ///
    /// The edits are in the order of the text, so apply them from the last to the first.
    /// Overlapping edits or mismatched text return a conflict before any mutation.
    pub fn prepare_revert(
        &self,
        transaction_id: &str,
        buffer: &Buffer,
    ) -> anyhow::Result<Vec<RevertEdit>> {
        self.prepare_checked_revert(transaction_id, |start, end, text| {
            buffer.text_in_char_range_matches(start, end, text)
        })
    }

    /// Replays the current transaction backward and selects its parent.
    ///
    /// Returns the cursor to restore and concrete replacements for anchor maintenance.
    /// External notifications and rendering remain the editor's responsibility.
    pub fn undo(&mut self, buffer: &mut Buffer) -> Option<(CursorSnapshot, Vec<AppliedTextEdit>)> {
        self.replay_with(HistoryDirection::Undo, |transaction| {
            buffer.replay_edits(transaction, HistoryDirection::Undo, &mut |_, _, _| {})
        })
    }

    /// Replays the selected child transaction and makes it current.
    ///
    /// Returns the cursor to restore and concrete replacements for anchor maintenance.
    /// External notifications and rendering remain the editor's responsibility.
    pub fn redo(&mut self, buffer: &mut Buffer) -> Option<(CursorSnapshot, Vec<AppliedTextEdit>)> {
        self.replay_with(HistoryDirection::Redo, |transaction| {
            buffer.replay_edits(transaction, HistoryDirection::Redo, &mut |_, _, _| {})
        })
    }
}
