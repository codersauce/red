//! Edits that Insert-mode keys make inside the insertion that Vimlet records for dot.

use super::FileVim;
use crate::config::EditingModel;
use crate::editor::{insert_keys::InsertEdit, Action, Editor, RenderBuffer, Runtime, TextPosition};
use vimlet::{Binding, Command, HostCommand, Input, Key, Lifecycle, Mode};

/// The host commands from this number on are entries of [`InsertEdits`].
const FIRST_EDIT: u64 = 16;

/// The longest typed text that is taken back one character at a time.
const LONGEST_TYPED_TEXT: usize = 100;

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
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let cursor = self.cursor_text_position();
        let file = self.current_buffer();
        let characters = file.position_to_char_idx(cursor) - file.position_to_char_idx(target);
        // Counts and the rows of a block repeat only text and Backspace.
        let once = self.file_vim.insertion_count <= 1 && self.file_vim.block_insertion().is_none();
        if once && characters > LONGEST_TYPED_TEXT {
            return self
                .run_insert_edit(InsertEdit::TakeBack(characters), buffer, runtime)
                .await;
        }
        loop {
            let cursor = self.cursor_text_position();
            if cursor <= target {
                return Ok(());
            }
            self.drive_file_vim(Input::key(Key::Backspace), None, buffer, runtime)
                .await?;
            if self.cursor_text_position() >= cursor {
                return Ok(());
            }
        }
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
            InsertEdit::Delete(_) | InsertEdit::TakeBack(_) => 1,
        };
        // Such an edit belongs to one place. It can't be repeated for a count or in the
        // other rows of a block.
        let counted = self.file_vim.insertion_count > 1 && matches!(edit, InsertEdit::Delete(_));
        if counted || self.file_vim.block_insertion().is_some() {
            self.file_vim.restart_insertion();
        }
        let command = self.file_vim.insert_edits.command(edit, copies);
        let mut input = Input::key(Key::Named("InsertEdit".into()));
        input.binding = Binding::Host(command);
        self.drive_file_vim(input, None, buffer, runtime).await
    }
}
