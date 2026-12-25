//! Edits that Insert-mode keys make inside the insertion that Vimlet records for dot.

use super::FileVim;
use crate::editor::{insert_keys::InsertEdit, Action, Editor, RenderBuffer, Runtime, TextPosition};
use crate::{config::EditingModel, editing::RopeText};
use vimlet::{
    AppliedEdit, Binding, Command, HostCommand, HostOutcome, Input, Key, Lifecycle, Mode,
    OperationKind, Replacement, TextSource as _, Transaction,
};

/// The host commands from this number on are entries of [`InsertEdits`].
const FIRST_EDIT: u64 = 16;

/// The edits that recorded insertions refer to.
#[derive(Default)]
pub(super) struct InsertEdits {
    /// Each edit is kept once, with the count that it was made with.
    known: Vec<(InsertEdit, usize)>,
}

impl InsertEdits {
    fn command(&mut self, edit: InsertEdit, copies: usize) -> HostCommand {
        let entry = (edit, copies);
        let index = match self.known.iter().position(|known| *known == entry) {
            Some(index) => index,
            None => {
                self.known.push(entry);
                self.known.len() - 1
            }
        };
        HostCommand {
            id: FIRST_EDIT + index as u64,
            repeatable: true,
        }
    }

    pub(super) fn get(&self, id: u64) -> Option<(InsertEdit, usize)> {
        let index = usize::try_from(id.checked_sub(FIRST_EDIT)?).ok()?;
        self.known.get(index).cloned()
    }
}

/// What the running insertion typed since it started or the cursor moved.
///
/// Vimlet repeats typed text for a count and in the rows of a block, but doesn't know which
/// part of it an [`InsertEdit`] took back.
#[derive(Default)]
pub(super) struct TypedText {
    /// The text that Vimlet would repeat.
    recorded: String,
    left: String,
    /// Whether the command opened a line for the text. Each copy of a count gets its own.
    opens_line: bool,
    /// Whether every further round of a count deletes what the round before it typed.
    restarts_line: bool,
    /// Whether older text was deleted, which happens only once.
    deleted_older: bool,
}

impl TypedText {
    /// Notes a change to the text before or after the cursor, as Vimlet records it.
    fn note_key(&mut self, replacements: &[Replacement], edits: &[AppliedEdit], cursor: usize) {
        let [replacement] = replacements else { return };
        if edits.is_empty() {
            return;
        }
        if !replacement.text.is_empty() {
            for edit in edits {
                self.recorded.push_str(&edit.inserted);
                self.left.push_str(&edit.inserted);
            }
        } else if replacement.range.end.0 == cursor {
            for text in [&mut self.recorded, &mut self.left] {
                text.truncate(text.prev_grapheme(text.len()));
            }
        }
    }

    fn note_edit(&mut self, edit: &InsertEdit) {
        match edit {
            InsertEdit::Delete(_) => self.deleted_older = true,
            InsertEdit::TakeBack {
                characters,
                restarts_line,
            } => {
                let end = self
                    .left
                    .char_indices()
                    .rev()
                    .take(*characters)
                    .last()
                    .map_or(self.left.len(), |(start, _)| start);
                self.left.truncate(end);
                self.restarts_line |= restarts_line;
            }
            InsertEdit::Lines(_) | InsertEdit::Block(_) => {}
        }
    }

    /// Follows an operation that the file has carried out.
    pub(super) fn follow(
        &mut self,
        kind: &OperationKind,
        edit: Option<&InsertEdit>,
        outcome: &HostOutcome,
        inserting: bool,
        cursor: usize,
    ) {
        let HostOutcome::Applied { edits, .. } = outcome else {
            return;
        };
        if let Some(edit) = edit {
            self.note_edit(edit);
        } else if let OperationKind::Edit {
            replacements,
            transaction,
            ..
        } = kind
        {
            if matches!(transaction, Transaction::Begin | Transaction::BreakInsert) {
                *self = Self::default();
            }
            if !inserting && *transaction == Transaction::Begin {
                self.opens_line = replacements.iter().any(|edit| edit.text.contains('\n'));
            }
            if inserting && matches!(transaction, Transaction::Begin | Transaction::Continue) {
                self.note_key(replacements, edits, cursor);
            }
        }
    }

    /// What the copies of a count should be. None if they don't look as expected.
    fn correct_count(&self, copies: &str) -> Option<String> {
        let line_break = if self.opens_line { "\n" } else { "" };
        let recorded = format!("{line_break}{}", self.recorded);
        let count = copies.len() / recorded.len();
        if copies != recorded.repeat(count) {
            return None;
        }
        if self.deleted_older || self.restarts_line && !self.opens_line {
            return Some(String::new());
        }
        Some(format!("{line_break}{}", self.left).repeat(count))
    }

    /// What a further row of a block should get. None if it doesn't look as expected.
    fn correct_row(&self, row: &str) -> Option<String> {
        let blanks = |text: &str| text.len() - text.trim_start_matches(' ').len();
        // Spaces before the text align the row, and the ones after it are the rest of a tab.
        // If the text itself is only spaces, it doesn't matter where they are split.
        let padding = if blanks(&self.recorded) == self.recorded.len() {
            0
        } else {
            blanks(row).checked_sub(blanks(&self.recorded))?
        };
        let (padding, text) = row.split_at(padding);
        let tail = text.strip_prefix(&self.recorded)?;
        if !tail.bytes().all(|byte| byte == b' ') {
            return None;
        }
        if self.left.is_empty() {
            return Some(String::new());
        }
        Some(format!("{padding}{}{tail}", self.left))
    }

    /// Corrects the copies that Vimlet adds when an insertion with a count or in a block ends.
    pub(super) fn correct_copies(&self, kind: &mut OperationKind, text: &RopeText, at: usize) {
        let OperationKind::Edit {
            replacements,
            cursor,
            transaction: Transaction::End,
            ..
        } = kind
        else {
            return;
        };
        let unchanged = self.recorded == self.left && !self.restarts_line && !self.deleted_older;
        if unchanged || self.recorded.is_empty() || replacements.is_empty() {
            return;
        }
        let mut corrected = false;
        replacements.retain_mut(|copies| {
            let counted = copies.range.start.0 == at;
            let text = if counted {
                self.correct_count(&copies.text)
            } else {
                self.correct_row(&copies.text)
            };
            let Some(text) = text else {
                return true;
            };
            corrected |= counted;
            copies.text = text;
            !copies.text.is_empty()
        });
        // For a count, the cursor ends on the last character of the last copy.
        if corrected || replacements.is_empty() {
            let copies = replacements
                .iter()
                .find(|copies| copies.range.start.0 == at);
            cursor.0 = match copies {
                Some(copies) if copies.text.ends_with('\n') => at + copies.text.len(),
                Some(copies) => at + copies.text.prev_grapheme(copies.text.len()),
                None if at > text.line_start(at) => text.prev_grapheme(at),
                None => at,
            };
        }
    }
}

impl FileVim {
    /// The count that a command gives to the insertion that it starts.
    pub(super) fn note_insertion_count(&mut self, input: &Input) {
        self.insertion_count = match &input.binding {
            Binding::Command(Command {
                action: vimlet::Action::Insert(_),
                count,
            }) => (*count).max(1),
            _ => 1,
        };
    }

    /// Goes on with an insertion that has no count and no further rows.
    fn restart_insertion(&mut self) {
        self.session
            .lifecycle(&mut self.state, Lifecycle::LeaveMode);
        self.state.sync_mode(Mode::Insert);
        self.insertion_count = 1;
        self.typed = TypedText::default();
        self.from_block = false;
        self.block_insertion = None;
    }
}

impl Editor {
    /// Whether arrow keys and Delete in Insert mode go to Vimlet.
    pub(in crate::editor) fn vim_insertion_takes_keys(&self) -> bool {
        self.file_vim.inserting()
            || self.is_insert()
                && self.config.editing_model == EditingModel::Vim
                && !self.multi_cursor_is_inserting()
    }

    /// Something else, such as an accepted suggestion, can have ended the insertion that
    /// Vimlet records. An arrow key starts a new one anyway.
    pub(super) fn resume_vim_insertion(&mut self) {
        if !self.file_vim.inserting() && self.vim_insertion_takes_keys() {
            self.file_vim.restart_insertion();
        }
    }

    /// Whether typed text goes to an insertion that Vimlet records.
    pub(in crate::editor) fn file_insertion_is_running(&self) -> bool {
        self.is_insert()
            && self.file_vim.inserting()
            && self.file_vim.document == Some(self.file_version())
    }

    /// Deletes back to `target`, which lies in text that the insertion typed.
    pub(in crate::editor) async fn take_back_typed_text(
        &mut self,
        target: TextPosition,
        restarts_line: bool,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let cursor = self.cursor_text_position();
        let file = self.current_buffer();
        let edit = InsertEdit::TakeBack {
            characters: file.position_to_char_idx(cursor) - file.position_to_char_idx(target),
            restarts_line,
        };
        self.run_insert_edit(edit, buffer, runtime).await
    }

    pub(in crate::editor) async fn type_in_file_insertion(
        &mut self,
        text: String,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        if text.contains('\n') && self.file_vim.block_insertion().is_some() {
            // Vim adds several lines only to the first row.
            self.file_vim.restart_insertion();
        }
        // Text over a selected snippet placeholder replaces it.
        let native = self
            .selected_snippet_range()
            .map(|_| Action::InsertPastedText(text.clone()));
        self.drive_file_vim(
            Input::key(Key::Text(text)),
            native.as_ref(),
            buffer,
            runtime,
        )
        .await
    }

    /// Makes an edit that dot makes again at its own cursor.
    pub(in crate::editor) async fn run_insert_edit(
        &mut self,
        edit: InsertEdit,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let copies = match edit {
            InsertEdit::Lines(_) | InsertEdit::Block(_) => self.file_vim.insertion_count,
            InsertEdit::Delete(_) | InsertEdit::TakeBack { .. } => 1,
        };
        // Any other edit belongs to one place and can't be repeated in the rows of a block.
        if self.file_vim.block_insertion().is_some() && !matches!(edit, InsertEdit::TakeBack { .. })
        {
            self.file_vim.restart_insertion();
        }
        let command = self.file_vim.insert_edits.command(edit, copies);
        let mut input = Input::key(Key::Named("InsertEdit".into()));
        input.binding = Binding::Host(command);
        self.drive_file_vim(input, None, buffer, runtime).await
    }
}
