//! Drive Vimlet operations against Red file buffers, native edit transactions and window state.

mod apply;
pub(super) use apply::actual_file_edit;
mod bindings;
mod insertion;
mod number;
mod registers;
pub(super) use registers::vim_register;
use registers::RegisterUse;
mod targets;

pub(super) use targets::syntax_target;

use crate::editing::RopeText;

use super::{
    Action, CaseTransform, Editor, Mode, RenderBuffer, Runtime, SemanticChange, SemanticChangeStep,
    TabStops, TextPosition,
};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation as _;
use vimlet::{
    Binding, ByteOffset, Command, DocumentVersion, DocumentView, EditTarget, EditingState,
    HostOperation, HostOutcome, HostResult, Input, Key, OperationKind, Operator, Session, Shape,
    Step,
};

pub(super) const REPEAT_HOST_CHANGE: u64 = 1;
/// Like the one above, but a count before `.` does not matter, as in Neovim.
const REPEAT_VISUAL_JOIN: u64 = 3;

#[derive(Default)]
pub(super) struct FileVim {
    pub(super) session: Session,
    pub(super) state: EditingState,
    document: Option<DocumentVersion>,
    pub(super) search: Option<HostOperation>,
    last_search: Option<String>,
    register_revision: u64,
    register: Option<registers::SelectedRegister>,
    last_change: registers::LastChange,
    number_change: Option<number::NumberChange>,
    /// Whether the last command started from a block selection.
    from_block: bool,
    /// Where the running insertion started, if it goes to every row of a block.
    block_insertion: Option<TextPosition>,
    /// How often Escape repeats the running insertion.
    insertion_count: usize,
    insert_edits: insertion::InsertEdits,
}

impl FileVim {
    pub(super) fn inserting(&self) -> bool {
        self.state.mode() == vimlet::Mode::Insert
    }

    pub(super) fn pending(&self) -> bool {
        self.state.has_pending_input() && self.search.is_none()
    }

    pub(super) fn block_insertion(&self) -> Option<TextPosition> {
        self.block_insertion.filter(|_| self.inserting())
    }

    pub(super) fn cancel_pending(&mut self) {
        self.forget_register();
        if self.pending() {
            self.session
                .lifecycle(&mut self.state, vimlet::Lifecycle::CancelPending);
        }
    }
}

struct FileGeometry(TabStops);

impl vimlet::Geometry for FileGeometry {
    fn width(&self, grapheme: &str, column: usize) -> usize {
        if grapheme == "\t" {
            self.0.advance(column)
        } else {
            crate::unicode_utils::document_cell_width(grapheme).max(1)
        }
    }
}

impl Editor {
    pub(super) fn file_version(&self) -> DocumentVersion {
        let buffer = self.current_buffer();
        DocumentVersion {
            id: buffer.id().as_u64(),
            revision: buffer.revision(),
        }
    }

    fn file_cursor_byte(&self) -> ByteOffset {
        ByteOffset(
            self.current_buffer()
                .position_to_byte_idx(self.cursor_text_position()),
        )
    }

    fn file_view<'a>(
        &self,
        rope: &'a RopeText,
        geometry: &'a dyn vimlet::Geometry,
    ) -> DocumentView<'a> {
        let mut view = DocumentView::new(rope, self.file_version(), self.file_cursor_byte());
        view.geometry = geometry;
        if self.is_visual() {
            if let Some(anchor) = self.selection_start {
                let pos = super::TextPosition::new(
                    anchor.y,
                    self.grapheme_to_char_on_line(anchor.x, anchor.y),
                );
                let anchor = ByteOffset(self.current_buffer().position_to_byte_idx(pos));
                let resolver = vimlet::MotionResolver::from_view(view);
                let width = resolver
                    .column(anchor.0)
                    .abs_diff(resolver.column(view.cursor.0))
                    + 1;
                view.selection = Some(vimlet::Selection {
                    anchor,
                    cursor: view.cursor,
                    shape: match self.mode {
                        Mode::VisualLine => Shape::Line,
                        Mode::VisualBlock => Shape::Block { width },
                        _ => Shape::Character,
                    },
                });
            }
        }
        view
    }

    /// The half-open display columns that an edit of the active Visual Block covers in every row.
    pub(super) fn visual_block_columns(&self) -> Option<Range<usize>> {
        self.with_visual_block(|_, resolver, selection| resolver.block_columns(selection))
    }

    /// The text of the active Visual Block, one line per row.
    pub(super) fn visual_block_text(&self) -> Option<String> {
        self.with_visual_block(|rope, resolver, selection| {
            let mut text = String::new();
            for range in resolver.block_range(selection).ranges {
                text.extend(rope.byte_slice(range.start.0..range.end.0).chunks());
                text.push('\n');
            }
            text
        })
    }

    fn with_visual_block<T>(
        &self,
        read: impl FnOnce(&RopeText, vimlet::MotionResolver<'_>, vimlet::Selection) -> T,
    ) -> Option<T> {
        let rope = RopeText(self.current_buffer().contents_snapshot());
        let geometry = FileGeometry(self.active_tab_stops().clone());
        let view = self.file_view(&rope, &geometry);
        let selection = view
            .selection
            .filter(|selection| matches!(selection.shape, Shape::Block { .. }))?;
        let resolver = vimlet::MotionResolver::from_view(view);
        Some(read(&rope, resolver, selection))
    }

    pub(super) fn run_file_visual_action<'a>(
        &'a mut self,
        action: &Action,
        buffer: &'a mut RenderBuffer,
        runtime: &'a mut Runtime,
    ) -> super::BoxFuture<'a, anyhow::Result<()>> {
        let (key, command) = match action {
            Action::InsertBlock => ('I', vimlet::Action::BlockInsert { append: false }),
            Action::AppendBlock => ('A', vimlet::Action::BlockInsert { append: true }),
            Action::Paste => ('p', vimlet::Action::Paste { before: false }),
            Action::PasteBefore => ('P', vimlet::Action::Paste { before: true }),
            Action::ReplaceSelection(character) => ('r', vimlet::Action::ReplaceChar(*character)),
            _ => {
                let (key, operator) = match action {
                    Action::Yank => ('y', Operator::Yank),
                    Action::ChangeSelection => ('c', Operator::Change),
                    Action::TransformSelection(CaseTransform::Lower) => ('u', Operator::Lowercase),
                    Action::TransformSelection(CaseTransform::Upper) => ('U', Operator::Uppercase),
                    Action::TransformSelection(CaseTransform::Toggle) => {
                        ('~', Operator::ToggleCase)
                    }
                    _ => ('d', Operator::Delete),
                };
                (
                    key,
                    vimlet::Action::Operate {
                        operator,
                        target: EditTarget::Selection,
                    },
                )
            }
        };
        self.sync_file_mode();
        self.run_file_vim_command(key, Command::new(command, 0), buffer, runtime)
    }

    #[inline(never)]
    pub(super) fn run_file_vim_command<'a>(
        &'a mut self,
        key: char,
        command: Command,
        buffer: &'a mut RenderBuffer,
        runtime: &'a mut Runtime,
    ) -> super::BoxFuture<'a, anyhow::Result<()>> {
        Box::pin(async move {
            let mut input = Input::key(Key::Char(key));
            input.binding = Binding::Command(command);
            self.drive_file_vim(input, None, buffer, runtime).await
        })
    }

    #[inline(never)]
    pub(super) fn repeat_file_vim<'a>(
        &'a mut self,
        count: u16,
        buffer: &'a mut RenderBuffer,
        runtime: &'a mut Runtime,
    ) -> super::BoxFuture<'a, anyhow::Result<()>> {
        if !self.file_vim.session.has_last_change() {
            self.set_legacy_message(Some("no change to repeat".into()));
            return Box::pin(async { Ok(()) });
        }
        self.run_file_vim_command(
            '.',
            Command::new(vimlet::Action::Repeat, usize::from(count)),
            buffer,
            runtime,
        )
    }

    #[inline(never)]
    pub(super) fn continue_file_vim<'a>(
        &'a mut self,
        action: &'a Action,
        buffer: &'a mut RenderBuffer,
        runtime: &'a mut Runtime,
    ) -> super::BoxFuture<'a, anyhow::Result<bool>> {
        Box::pin(async move {
            let key = match action {
                Action::InsertCharAtCursorPos(c) => Some(Key::Char(*c)),
                Action::InsertPastedText(s) | Action::InsertString(s) => Some(Key::Text(s.clone())),
                Action::InsertNewLine => Some(Key::Enter),
                Action::InsertTab => Some(Key::Tab),
                Action::DeletePreviousChar => Some(Key::Backspace),
                Action::MoveLeft => Some(Key::Left),
                Action::MoveRight => Some(Key::Right),
                Action::MoveUp => Some(Key::Up),
                Action::MoveDown => Some(Key::Down),
                Action::MoveToLineStart => Some(Key::Home),
                Action::MoveToLineEnd => Some(Key::End),
                Action::EnterMode(Mode::Normal) => Some(Key::Escape),
                _ => None,
            };
            if let Some(key) = key
                .filter(|_| self.is_insert() && self.file_vim.document == Some(self.file_version()))
            {
                self.drive_file_vim(Input::key(key), Some(action), buffer, runtime)
                    .await?;
                return Ok(true);
            }
            // The list of suggestions belongs to the insertion. If one of these does change
            // the text, the next key sees the new version and ends the insertion here.
            if matches!(
                action,
                Action::RequestCompletion
                    | Action::RequestCompletionWithTrigger(_)
                    | Action::ApplyCompletion { .. }
                    | Action::ApplyResolvedCompletion { .. }
                    | Action::CloseDialog
                    | Action::SignatureHelp
                    | Action::DeletePreviousWord
                    | Action::DeleteToLineStart
                    | Action::InsertRegister
                    | Action::InsertFromRegister(_)
            ) && self.file_vim.document == Some(self.file_version())
            {
                return Ok(false);
            }
            self.file_vim
                .session
                .lifecycle(&mut self.file_vim.state, vimlet::Lifecycle::LeaveMode);
            if let Some(pending) = &mut self.pending_semantic_change {
                pending.vimlet = false;
            }
            Ok(false)
        })
    }

    /// Types an accepted suggestion with the keys that the running block insertion repeats
    /// in every row. Returns false if the suggestion needs more than that.
    pub(super) async fn type_completion_in_block(
        &mut self,
        edit: &crate::lsp::TextEdit,
        item: &crate::lsp::CompletionResponseItem,
        commit_character: Option<char>,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<bool> {
        let Some(start) = self.file_vim.block_insertion() else {
            return Ok(false);
        };
        let Ok(edit) = super::completion_edit_from_lsp(
            &self.current_buffer().contents(),
            edit,
            item.insert_text_format.as_ref(),
            /*is_main*/ true,
        ) else {
            return Ok(false);
        };
        let range = edit.range;
        let mut text = edit.new_text;
        text.extend(commit_character);
        let cursor = self.cursor_text_position();
        if range.end != cursor || range.start.line != cursor.line || text.contains(['\n', '\r']) {
            return Ok(false);
        }
        let line = self.current_buffer().get(cursor.line).unwrap_or_default();
        let typed: String = line
            .chars()
            .take(cursor.character)
            .skip(range.start.character)
            .collect();
        // Backspace removes whole characters, so an accent decides about its letter too.
        let kept = typed
            .graphemes(true)
            .zip(text.graphemes(true))
            .take_while(|(old, new)| old == new)
            .map(|(same, _)| same.chars().count())
            .sum::<usize>();
        // Only what was typed since the start exists in every row.
        if start.line != cursor.line || range.start.character + kept < start.character {
            return Ok(false);
        }
        let removed: String = typed.chars().skip(kept).collect();
        for _ in 0..crate::unicode_utils::grapheme_len(&removed) {
            self.continue_file_vim(&Action::DeletePreviousChar, buffer, runtime)
                .await?;
        }
        let added: String = text.chars().skip(kept).collect();
        if !added.is_empty() {
            self.continue_file_vim(&Action::InsertString(added), buffer, runtime)
                .await?;
        }
        Ok(true)
    }

    pub(super) fn execute_file_or_native_action<'a>(
        &'a mut self,
        action: &'a Action,
        buffer: &'a mut RenderBuffer,
        runtime: &'a mut Runtime,
        tracking: bool,
    ) -> super::BoxFuture<'a, anyhow::Result<bool>> {
        if let Action::VimletInput(input) = action {
            self.set_legacy_message(None);
            return Box::pin(async move {
                self.resume_vim_insertion();
                self.drive_file_vim(input.clone(), None, buffer, runtime)
                    .await?;
                Ok(false)
            });
        }
        let types = self.is_insert()
            && matches!(
                action,
                Action::InsertCharAtCursorPos(_)
                    | Action::InsertPastedText(_)
                    | Action::InsertString(_)
                    | Action::InsertNewLine
                    | Action::InsertTab
                    | Action::DeletePreviousChar
            );
        // Native commands can recursively dispatch more actions on the detached editor's stack.
        if !self.file_vim.inserting() && !types {
            return self.execute_action_inner(action, buffer, runtime, tracking);
        }
        Box::pin(async move {
            if self.file_vim.inserting() && self.continue_file_vim(action, buffer, runtime).await? {
                return Ok(false);
            }
            // After a suggestion was accepted, for example, Vimlet doesn't see these keys.
            let from = self.cursor_text_position();
            if types {
                self.insertion_edit_starts();
            }
            let result = self
                .execute_action_inner(action, buffer, runtime, tracking)
                .await;
            if types {
                self.insertion_edited(from);
            }
            result
        })
    }

    pub(super) async fn drive_file_vim(
        &mut self,
        mut input: Input,
        native: Option<&Action>,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        if self.current_buffer().directory.is_some() {
            // An operator such as `d` has started and would wait for its motion forever.
            self.file_vim.cancel_pending();
            self.waiting_command = None;
            self.set_legacy_message(Some("Directory buffers are read-only".into()));
            return Ok(());
        }
        if !self.file_vim.inserting() {
            self.file_vim.from_block = self.mode == Mode::VisualBlock;
            self.file_vim.block_insertion = None;
            self.file_vim.note_insertion_count(&input);
        }
        let mut command = registers::CommandUse::new(
            &input,
            self.file_vim.inserting(),
            self.current_buffer().revision(),
        );
        match self.begin_register_use(&command).await {
            RegisterUse::Ready => {}
            RegisterUse::Empty => {
                command.paste = false;
                input.binding = Binding::Command(Command::new(
                    vimlet::Action::Operate {
                        operator: Operator::Delete,
                        target: EditTarget::Selection,
                    },
                    0,
                ));
            }
            RegisterUse::Cancel => return Ok(()),
        }
        if command.paste && !self.file_vim.borrows_register() {
            self.refresh_default_register_from_system_clipboard().await;
            if let Some(content) = self.registers.get(&super::DEFAULT_REGISTER) {
                let register = vim_register(content);
                let bank = self.file_vim.session.registers_mut();
                if !bank.get('"').is_some_and(|r| {
                    r.text() == register.text()
                        && std::mem::discriminant(&r.shape())
                            == std::mem::discriminant(&register.shape())
                }) {
                    bank.set('"', register);
                    self.file_vim.register_revision = bank.unnamed_revision();
                }
            } else {
                return Ok(());
            }
        }
        let join = self.join_to_repeat(&input);
        // Native insert and mode hooks dispatch nested actions. They share the open Red
        // transaction, while this invocation retains the outstanding Vimlet operation.
        let mut vim = std::mem::take(&mut self.file_vim);
        let rope = RopeText(self.current_buffer().contents_snapshot());
        let geometry = FileGeometry(self.active_tab_stops().clone());
        let view = self.file_view(&rope, &geometry);
        let literal = vim.state.pending_character_motion();
        let pending = vim.state.has_pending_input();
        let escape = input.key == Key::Escape;
        let key = if let Key::Char(c) = input.key {
            Some(c)
        } else {
            None
        };
        input.origin = vimlet::InputOrigin::Injected;
        let step = vim.session.handle(&mut vim.state, input, view);
        if pending {
            if step == Step::AwaitingInput {
                if let Some(c) = key {
                    self.waiting_command.get_or_insert_with(String::new).push(c);
                }
            } else {
                self.waiting_command = None;
                if step == Step::Consumed && !escape {
                    if literal.is_some() {
                        self.set_routine_warning(Some("character not found".into()));
                    } else {
                        self.set_legacy_message(Some("invalid operator motion".into()));
                    }
                }
            }
        }
        let result = self
            .finish_file_steps(&mut vim, step, native, buffer, runtime)
            .await;
        if result.is_err() {
            vim.session
                .lifecycle(&mut vim.state, vimlet::Lifecycle::LeaveMode);
        }
        self.end_register_use(&mut vim, command);
        self.file_vim = vim;
        if let Some((_, join)) = join.filter(|(before, _)| *before != self.file_version()) {
            self.file_vim.session.record_host_change(REPEAT_VISUAL_JOIN);
            self.last_semantic_change =
                Some(SemanticChange::Recipe(vec![SemanticChangeStep::Action(
                    Action::VimletInput(join),
                )]));
        }
        result
    }

    /// Vimlet joins a selection, but fails when `.` repeats that. So `.` joins as many lines
    /// from the cursor instead. Returns that command and the text's version before the join.
    fn join_to_repeat(&self, input: &Input) -> Option<(DocumentVersion, Input)> {
        let selection = self.selection.filter(|_| self.is_visual())?;
        let mut input = input.clone();
        let Binding::Command(command) = &mut input.binding else {
            return None;
        };
        if !matches!(command.action, vimlet::Action::Join { .. }) {
            return None;
        }
        command.count = selection.y0.abs_diff(selection.y1) + 1;
        Some((self.file_version(), input))
    }

    async fn finish_file_steps(
        &mut self,
        vim: &mut FileVim,
        mut step: Step,
        native: Option<&Action>,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        while let Step::HostOperation(mut op) = step {
            // Vimlet retains the host command for dot. Resolve its targets against
            // each new revision, then use the ordinary file edit transaction.
            if let OperationKind::Host { command, count } = op.kind {
                if command.id == number::ADJUST_NUMBER {
                    let rope = RopeText(self.current_buffer().contents_snapshot());
                    let geometry = FileGeometry(self.active_tab_stops().clone());
                    let view = self.file_view(&rope, &geometry);
                    op.kind = vim.number_change.expect("number command").edit(view, count);
                }
            }
            let insert_edit = match op.kind {
                OperationKind::Host { command, .. } => vim.insert_edits.get(command.id),
                _ => None,
            };
            let from = self.cursor_text_position();
            let outcome = if let Some((edit, copies)) = insert_edit {
                let outcome = self.apply_recorded_insert_edit(&edit, copies);
                if self.file_version() != op.expected {
                    self.notify_change(runtime).await?;
                }
                self.render(buffer)?;
                outcome
            } else if let OperationKind::Resolve {
                request: vimlet::TargetRequest::Search { backward, repeat },
                count,
            } = op.kind
            {
                let direction = if backward {
                    super::SearchDirection::Backward
                } else {
                    super::SearchDirection::Forward
                };
                if !repeat {
                    self.begin_search(direction);
                    vim.search = Some(op);
                    self.render(buffer)?;
                    return Ok(());
                }
                match &vim.last_search {
                    Some(pattern) => self.file_search_target(pattern, direction, count),
                    None => HostOutcome::Rejected,
                }
            } else {
                Box::pin(self.apply_file_operation(
                    &op,
                    vim.state.pending_edit_command(),
                    native,
                    buffer,
                    runtime,
                ))
                .await?
            };
            if let OperationKind::Edit {
                transaction: vimlet::Transaction::BreakInsert,
                ..
            } = op.kind
            {
                // As in Neovim, what follows an arrow key isn't repeated.
                if self.cursor_text_position() != from {
                    vim.insertion_count = 1;
                }
            }
            let accepted = outcome != HostOutcome::Rejected;
            let rope = RopeText(self.current_buffer().contents_snapshot());
            let geometry = FileGeometry(self.active_tab_stops().clone());
            let view = self.file_view(&rope, &geometry);
            let result = HostResult {
                operation: op.id,
                before: op.expected,
                after: view.version,
                cursor: view.cursor,
                selection: view.selection,
                outcome,
            };
            step = vim.session.resume(&mut vim.state, result, view);
            if !accepted {
                vim.session
                    .lifecycle(&mut vim.state, vimlet::Lifecycle::LeaveMode);
            }
            if let Some(pending) = &mut self.pending_semantic_change {
                if matches!(
                    op.kind,
                    OperationKind::Edit { .. } | OperationKind::Transform { .. }
                ) {
                    pending.vimlet = accepted && pending.repeat_recipe.is_none();
                }
            }
            if accepted && vim.register_revision != vim.session.registers().unnamed_revision() {
                self.store_vim_registers(vim).await;
            }
            if self.clipboard_notice.is_some() {
                self.render(buffer)?;
            }
        }
        vim.document = Some(self.file_version());
        if vim.from_block && vim.inserting() && vim.block_insertion.is_none() {
            vim.block_insertion = Some(self.cursor_text_position());
        }
        if let Step::Error(error) = step {
            anyhow::bail!("file Vim input: {error}");
        }
        Ok(())
    }
}

fn red_register(register: &vimlet::Register) -> super::Content {
    match register.shape() {
        Shape::Line => super::Content::linewise(register.text().to_owned()),
        // Red's clipboard notation terminates every rectangular row.
        Shape::Block { .. } => super::Content::blockwise(format!("{}\n", register.text())),
        Shape::Character => super::Content::charwise(register.text().to_owned()),
    }
}
