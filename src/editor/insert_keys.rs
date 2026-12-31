//! Vim's Insert-mode keys that delete backwards or insert a register.
//!
//! Text that the running insertion typed is taken back as with Backspace, so dot, counts and
//! the rows of a block insertion repeat what is left. Older text and registers with whole
//! lines or blocks are edits of their own, which dot makes again at the new place.

use std::ops::Range;

use super::{
    file_vim::{actual_file_edit, vim_register},
    with_line_ending, Action, BoxFuture, Content, ContentKind, Editor, KeyAction, Mode,
    RenderBuffer, Runtime, TextPosition, TextRange, DEFAULT_REGISTER,
};
use crate::{
    buffer::BufferId,
    config::EditingModel,
    editing::{line_after, map_line, LineHunk},
    keyboard::{modal_key, types_character},
    tab_stops::TabStops,
    undo::CursorSnapshot,
    unicode_utils::{display_width_with_tabs, trim_line_ending},
    window_types::WindowId,
};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind};
use vimlet::{HostOutcome, Key, Shape};

/// How far a key deletes backwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Backwards {
    /// `Ctrl-w`
    Word,
    /// `Ctrl-u`
    Line,
}

/// An edit inside an insertion that is more than typed text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum InsertEdit {
    Delete(Backwards),
    /// Takes back this many typed characters at once.
    TakeBack(usize),
    /// Whole lines, which go above the line of the cursor.
    Lines(String),
    /// The rows of a block, which go to the column of the cursor.
    Block(String),
}

/// Where `Ctrl-w` and `Ctrl-u` stop once before they delete older text. It moves as in
/// Neovim, where both keys also start a new undo step (`Ctrl-g u`).
#[derive(Debug, Clone, Copy)]
pub(super) struct InsertionStop {
    buffer: BufferId,
    window: Option<WindowId>,
    /// Where the insertion started, or went on after the cursor moved.
    start: TextPosition,
    stop: TextPosition,
    /// Whether the stop is still the start.
    follows_start: bool,
    /// Whether the cursor moved since the last edit.
    moved: bool,
    /// Whether anything was edited since the insertion or the undo step started.
    edited: bool,
}

/// What a running insertion remembers, before something else than the user edits its file.
pub(super) struct InsertionPlaces {
    cursor: TextPosition,
    /// The line of the cursor.
    line: String,
    /// Where the typed text starts, and where Ctrl-U and Ctrl-W stop.
    entry: Option<TextPosition>,
    start: Option<TextPosition>,
    stop: Option<TextPosition>,
    /// The text that each cursor has typed, if there are several.
    cursors: Option<Vec<Range<TextPosition>>>,
}

impl InsertionPlaces {
    pub(super) fn map(self, place: impl Fn(TextPosition) -> TextPosition) -> Self {
        Self {
            cursor: place(self.cursor),
            line: self.line,
            entry: self.entry.map(&place),
            start: self.start.map(&place),
            stop: self.stop.map(&place),
            cursors: self.cursors.map(|cursors| {
                cursors
                    .into_iter()
                    .map(|typed| place(typed.start)..place(typed.end))
                    .collect()
            }),
        }
    }
}

impl Editor {
    /// Call this before an edit that doesn't come from the insertion, such as one of an agent,
    /// and [`Self::move_insertion`] or [`Self::put_insertion`] after it.
    pub(super) fn insertion_places(&self) -> Option<InsertionPlaces> {
        let cursors = self.inserting_cursors();
        let insertion = self
            .insertion_stop
            .filter(|insertion| insertion.buffer == self.current_buffer().id());
        (self.is_insert() && (insertion.is_some() || cursors.is_some())).then(|| InsertionPlaces {
            cursor: self.cursor_text_position(),
            line: self.current_line_contents().unwrap_or_default(),
            entry: self.typed_text_start(),
            start: insertion.map(|insertion| insertion.start),
            stop: insertion.map(|insertion| insertion.stop),
            cursors,
        })
    }

    /// Moves the insertion to where its lines are now. If text before its start changed on the
    /// line of the cursor, the start moves like the cursor.
    pub(super) fn move_insertion(&mut self, places: Option<InsertionPlaces>, hunks: &[LineHunk]) {
        let Some(places) = places else {
            return;
        };
        let (before, now) = (places.cursor, self.cursor_text_position());
        let line = self.current_line_contents().unwrap_or_default();
        let unchanged = places
            .line
            .chars()
            .zip(line.chars())
            .take_while(|(old, new)| old == new)
            .count();
        let moved = places.map(|place| {
            if place.line != before.line {
                return TextPosition::new(map_line(place.line, hunks), place.character);
            }
            let character = if place.character <= unchanged {
                place.character
            } else {
                (place.character + now.character).saturating_sub(before.character)
            };
            TextPosition::new(now.line, character)
        });
        self.put_insertion(moved, hunks);
    }

    /// Goes on with the insertion at `places`, which fit the text after `hunks`.
    pub(super) fn put_insertion(&mut self, places: InsertionPlaces, hunks: &[LineHunk]) {
        if let Some(cursors) = &places.cursors {
            self.move_inserting_cursors(cursors);
            return;
        }
        if let Some(insertion) = &mut self.insertion_stop {
            insertion.start = places.start.unwrap_or(insertion.start);
            insertion.stop = places.stop.unwrap_or(insertion.stop);
        }
        self.insert_entry_cursor = places.entry.map(|entry| {
            let x = self.char_to_grapheme_on_line(entry.character, entry.line);
            CursorSnapshot::new(x, entry.line, self.window().vtop)
        });
        if let Some(block) = &mut self.pending_select_action {
            block.rows.retain_mut(|row| match line_after(*row, hunks) {
                Some(line) => {
                    *row = line;
                    true
                }
                None => false,
            });
        }
    }

    /// Notes that an insertion starts at the cursor.
    pub(super) fn start_insertion(&mut self) {
        let start = self.cursor_text_position();
        self.insert_entry_cursor = Some(self.cursor_snapshot());
        self.insertion_stop = Some(InsertionStop {
            buffer: self.current_buffer().id(),
            window: self.window_manager.active_stable_window_id(),
            start,
            stop: start,
            follows_start: true,
            moved: false,
            edited: false,
        });
    }

    /// Notes that an insertion starts in a new line. The stop is before its indentation.
    pub(super) fn start_insertion_in_new_line(&mut self) {
        self.start_insertion();
        if let Some(insertion) = &mut self.insertion_stop {
            insertion.start.character = 0;
            insertion.stop.character = 0;
        }
    }

    /// Starts the insertion anew if a key of the user's went to another file or window.
    fn insertion_follows_view(&mut self) {
        let view = (
            self.current_buffer().id(),
            self.window_manager.active_stable_window_id(),
        );
        if self
            .insertion_stop
            .is_some_and(|insertion| (insertion.buffer, insertion.window) != view)
        {
            self.start_insertion();
        }
    }

    /// Notes that a key such as an arrow moved the cursor inside the insertion.
    pub(super) fn insertion_cursor_moved(&mut self) {
        self.insert_entry_cursor = Some(self.cursor_snapshot());
        if let Some(insertion) = &mut self.insertion_stop {
            insertion.moved = true;
        }
    }

    /// Call this before an edit of the insertion, with the cursor still at its old place.
    pub(super) fn insertion_edit_starts(&mut self) {
        self.insertion_follows_view();
        let cursor = self.cursor_text_position();
        let Some(insertion) = &mut self.insertion_stop else {
            return;
        };
        if insertion.follows_start {
            insertion.stop = insertion.start;
        }
        if std::mem::take(&mut insertion.moved) {
            insertion.start = cursor;
            // Typing on further to the right belongs to the same insertion.
            if insertion.edited && cursor.character > insertion.stop.character {
                insertion.follows_start = false;
            }
        }
        insertion.edited = true;
    }

    /// Call this after an edit of the insertion that began with the cursor at `from`.
    pub(super) fn insertion_edited(&mut self, from: TextPosition) {
        let cursor = self.cursor_text_position();
        if cursor >= from {
            return;
        }
        if self.typed_text_start().is_some_and(|start| cursor < start) {
            self.insert_entry_cursor = Some(self.cursor_snapshot());
        }
        let Some(insertion) = &mut self.insertion_stop else {
            return;
        };
        if from.character == 0 && from.line == insertion.start.line {
            // The line of the start was joined to the one above.
            insertion.start = cursor;
        }
        let stop = &mut insertion.stop;
        if cursor.line == stop.line && cursor.character < stop.character {
            *stop = cursor;
        }
    }

    /// Keeps the stop where it is from now on, as an undo step inside an insertion does.
    fn freeze_insertion_stop(&mut self) {
        self.insertion_follows_view();
        let cursor = self.cursor_text_position();
        if let Some(insertion) = &mut self.insertion_stop {
            if std::mem::take(&mut insertion.follows_start) {
                insertion.stop = insertion.start;
            }
            insertion.start = cursor;
            insertion.moved = false;
            insertion.edited = false;
        }
    }

    /// Whether a dialog such as a picker gets the keys. Suggestions leave them to the file.
    pub(super) fn dialog_takes_keys(&self) -> bool {
        self.current_dialog
            .as_ref()
            .is_some_and(|dialog| !dialog.allows_event_passthrough())
    }

    /// Closes the suggestions first when a key other than Escape leaves Insert mode.
    pub(super) fn leaving_insert(&self, action: KeyAction) -> KeyAction {
        match action {
            KeyAction::Single(action @ Action::EnterMode(Mode::Normal))
                if self.current_dialog.is_some() =>
            {
                KeyAction::Multiple(vec![Action::CloseDialog, action])
            }
            action => action,
        }
    }

    /// The key that `Ctrl-h`, `Ctrl-j`, `Ctrl-m`, `Ctrl-i` or `Ctrl-[` stands for, unless it
    /// is mapped.
    pub(super) fn insert_key_alias(&self, event: &Event) -> Option<Event> {
        let Event::Key(key) = event else { return None };
        // Helix and dialogs such as pickers have their own meanings for these keys.
        if !self.inline_editor_focused()
            || key.modifiers != KeyModifiers::CONTROL
            || self.insert_register_pending
            || self.waiting_key_action.is_some()
            || self.config.editing_model != EditingModel::Vim
            || self.dialog_takes_keys()
        {
            return None;
        }
        let code = match key.code {
            KeyCode::Char('h') => KeyCode::Backspace,
            KeyCode::Char('j' | 'm') => KeyCode::Enter,
            KeyCode::Char('i') => KeyCode::Tab,
            KeyCode::Char('[') => KeyCode::Esc,
            _ => return None,
        };
        let mapped = Self::key_string_for_event(event)
            .is_some_and(|key| self.config.keys.insert.contains_key(&key));
        (!mapped).then_some(Event::Key(KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            ..*key
        }))
    }

    /// Handles the key after `Ctrl-r`, which names the register.
    pub(super) fn insert_register_input(&mut self, event: &Event) -> Option<KeyAction> {
        if !self.insert_register_pending {
            return None;
        }
        if !self.inline_editor_focused() || self.dialog_takes_keys() {
            self.cancel_insert_register();
            return None;
        }
        let key = match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => key,
            Event::Mouse(mouse) if mouse.kind != MouseEventKind::Moved => {
                self.cancel_insert_register();
                return None;
            }
            Event::Paste(_) => {
                self.cancel_insert_register();
                return None;
            }
            _ => return None,
        };
        let name = match key.code {
            KeyCode::Char(name) if types_character(key.modifiers) => Some(name),
            // In Vim these say how to insert the text. Red always inserts it unchanged.
            _ if matches!(modal_key(*key), Some(Key::Ctrl('r' | 'o' | 'p'))) => {
                return Some(KeyAction::None);
            }
            _ => None,
        };
        self.cancel_insert_register();
        Some(name.map_or(KeyAction::None, |name| {
            KeyAction::Single(Action::InsertFromRegister(name))
        }))
    }

    fn cancel_insert_register(&mut self) {
        self.insert_register_pending = false;
        self.waiting_command = None;
    }

    pub(super) fn run_insert_key<'a>(
        &'a mut self,
        action: &'a Action,
        buffer: &'a mut RenderBuffer,
        runtime: &'a mut Runtime,
    ) -> BoxFuture<'a, anyhow::Result<()>> {
        Box::pin(async move {
            if !self.is_insert() {
                return Ok(());
            }
            self.scheduled_completion = None;
            if self
                .current_dialog
                .as_ref()
                .is_some_and(|dialog| dialog.allows_event_passthrough())
            {
                self.execute(&Action::CloseDialog, buffer, runtime).await?;
            }
            if *action == Action::InsertRegister {
                self.insert_register_pending = true;
                self.waiting_command = Some("Ctrl-r".into());
                return self.render(buffer);
            }
            // The keys that make up one edit are drawn and published together.
            self.begin_edit_batch();
            let result = match action {
                Action::DeletePreviousWord => {
                    self.delete_backwards(Backwards::Word, buffer, runtime)
                        .await
                }
                Action::DeleteToLineStart => {
                    self.delete_backwards(Backwards::Line, buffer, runtime)
                        .await
                }
                Action::InsertFromRegister(name) => {
                    self.insert_from_register(*name, buffer, runtime).await
                }
                _ => Ok(()),
            };
            self.finish_edit_batch(buffer, runtime).await?;
            result?;
            self.render(buffer)
        })
    }

    async fn delete_backwards(
        &mut self,
        kind: Backwards,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        // Undo brings back what the key deletes, but keeps what was typed before.
        self.pause_edit_transaction();
        self.begin_transaction("insert");
        if self
            .selected_snippet_range()
            .is_some_and(|range| range.start != range.end)
        {
            self.execute(&Action::DeleteSnippetPlaceholder, buffer, runtime)
                .await?;
            return Ok(());
        }
        if self.multi_cursor_is_inserting() {
            self.delete_backwards_at_multi_cursors(kind);
            return self.notify_change(runtime).await;
        }
        self.freeze_insertion_stop();
        let cursor = self.cursor_text_position();
        let stop = self.insertion_stop.map(|insertion| insertion.stop);
        let Some(target) = self.backwards_target(kind, cursor, stop) else {
            return Ok(());
        };
        if self.file_insertion_is_running() {
            let start = self.typed_text_start();
            if start.is_some_and(|start| target >= start) {
                return self.take_back_typed_text(target, buffer, runtime).await;
            }
            return self
                .run_insert_edit(InsertEdit::Delete(kind), buffer, runtime)
                .await;
        }
        self.apply_insert_edit(&InsertEdit::Delete(kind), 1);
        self.notify_change(runtime).await
    }

    async fn insert_from_register(
        &mut self,
        name: char,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let register = match self.register_to_insert(name).await {
            Ok(register) => register,
            Err(message) => {
                self.set_legacy_message(Some(message));
                return Ok(());
            }
        };
        let text = crate::unicode_utils::normalize_newlines(register.text()).into_owned();
        if text.is_empty() {
            return Ok(());
        }
        self.begin_transaction("insert");
        if self.multi_cursor_is_inserting() {
            // The rows that several cursors yanked go back to one cursor each.
            // The clipboard can hold something else by now than what Red stored.
            let content = [name.to_ascii_lowercase(), DEFAULT_REGISTER]
                .iter()
                .filter_map(|name| self.registers.get(name))
                .find(|content| {
                    content.kind == ContentKind::Blockwise && vim_register(content) == register
                })
                .cloned()
                .unwrap_or_else(|| Content::charwise(text));
            self.insert_register_at_multi_cursors(&content);
            return self.notify_change(runtime).await;
        }
        let edit = match register.shape() {
            Shape::Line => InsertEdit::Lines(text),
            Shape::Block { .. } => InsertEdit::Block(text),
            Shape::Character => {
                return self.type_text_literally(text, buffer, runtime).await;
            }
        };
        if self.file_insertion_is_running() {
            return self.run_insert_edit(edit, buffer, runtime).await;
        }
        self.apply_insert_edit(&edit, 1);
        self.notify_change(runtime).await
    }

    async fn type_text_literally(
        &mut self,
        text: String,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        if self.file_insertion_is_running() {
            return self.type_in_file_insertion(text, buffer, runtime).await;
        }
        let range = self
            .take_selected_snippet_range()
            .unwrap_or_else(|| TextRange::insertion(self.cursor_text_position()));
        let text = self.with_line_ending_near(&text, range.start.line);
        let end = self.current_buffer().range_for_text(range.start, &text).end;
        self.replace_range(range, &text);
        self.move_to_insert_text_position(end);
        self.notify_change(runtime).await
    }

    /// Where the text starts that was typed without moving the cursor.
    fn typed_text_start(&self) -> Option<TextPosition> {
        self.insert_entry_cursor.map(|entry| {
            TextPosition::new(entry.y, self.grapheme_to_char_on_line(entry.x, entry.y))
        })
    }

    /// The first position that the key deletes, or `None` at the start of the file. A deletion
    /// ends at `stop`, and the next one goes past it.
    pub(super) fn backwards_target(
        &self,
        kind: Backwards,
        cursor: TextPosition,
        stop: Option<TextPosition>,
    ) -> Option<TextPosition> {
        let line = cursor.line;
        if cursor.character == 0 {
            let previous = line.checked_sub(1)?;
            return Some(TextPosition::new(
                previous,
                self.line_character_len(previous),
            ));
        }
        let contents = self.current_buffer().get(line).unwrap_or_default();
        let character = match kind {
            Backwards::Word => {
                let before: String = contents.chars().take(cursor.character).collect();
                previous_word_start(&before)
            }
            Backwards::Line => {
                let indentation = Self::leading_indentation_text(&contents).chars().count();
                if indentation < cursor.character {
                    indentation
                } else {
                    0
                }
            }
        };
        let stop = stop
            .filter(|stop| stop.line == line && stop.character < cursor.character)
            .map_or(0, |stop| stop.character);
        Some(TextPosition::new(line, character.max(stop)))
    }

    /// Makes the edit at the cursor. Returns whether it changed the text.
    pub(super) fn apply_insert_edit(&mut self, edit: &InsertEdit, copies: usize) -> bool {
        let revision = self.current_buffer().revision();
        let from = self.cursor_text_position();
        // As in Neovim, whole lines and blocks don't count as typing for the stop.
        if !matches!(edit, InsertEdit::Lines(_) | InsertEdit::Block(_)) {
            self.insertion_edit_starts();
        }
        match edit {
            InsertEdit::Delete(kind) => {
                let cursor = self.cursor_text_position();
                let stop = self.insertion_stop.map(|insertion| insertion.stop);
                let Some(target) = self.backwards_target(*kind, cursor, stop) else {
                    return false;
                };
                self.generated_indent = None;
                self.replace_range(TextRange::new(target, cursor), "");
                self.move_to_insert_text_position(target);
            }
            InsertEdit::TakeBack(characters) => {
                let cursor = self.cursor_text_position();
                let end = self.current_buffer().position_to_char_idx(cursor);
                let start = end.saturating_sub(*characters);
                let target = self.current_buffer().char_idx_to_position(start);
                self.replace_range(TextRange::new(target, cursor), "");
                self.move_to_insert_text_position(target);
            }
            InsertEdit::Lines(text) => {
                let line = self.buffer_line();
                let ending = self.line_ending_near(line);
                let text = with_line_ending(text, ending).repeat(copies.max(1));
                let lines = text.matches('\n').count();
                self.replace_range(TextRange::insertion(TextPosition::new(line, 0)), &text);
                self.move_to_insert_text_position(TextPosition::new(line + lines, 0));
                self.insert_entry_cursor = Some(self.cursor_snapshot());
            }
            InsertEdit::Block(text) => {
                for _ in 0..copies.max(1) {
                    self.insert_block_rows(text);
                }
                self.insert_entry_cursor = Some(self.cursor_snapshot());
            }
        }
        self.insertion_edited(from);
        self.current_buffer().revision() != revision
    }

    /// The outcome of [`Self::apply_insert_edit`] for an insertion that vimlet records.
    pub(super) fn apply_recorded_insert_edit(
        &mut self,
        edit: &InsertEdit,
        copies: usize,
    ) -> HostOutcome {
        if self.current_buffer().is_read_only() {
            return HostOutcome::Rejected;
        }
        let before = self.current_buffer().contents_snapshot();
        let changed = self.apply_insert_edit(edit, copies);
        HostOutcome::Applied {
            edits: actual_file_edit(&before, &self.current_buffer().contents_snapshot())
                .into_iter()
                .collect(),
            changed,
        }
    }

    /// Puts each row into its own line at the cursor's column, and the cursor behind the last.
    fn insert_block_rows(&mut self, text: &str) {
        let stops = self.active_tab_stops().clone();
        let cursor = self.cursor_text_position();
        let contents = self.current_buffer().get(cursor.line).unwrap_or_default();
        let before: String = contents.chars().take(cursor.character).collect();
        let column = display_width_with_tabs(&before, &stops);
        let rows: Vec<&str> = text.split('\n').collect();
        let width = rows
            .iter()
            .map(|row| display_width_with_tabs(row, 1))
            .max()
            .unwrap_or_default();
        let ending = self.line_ending_near(cursor.line);
        let mut end = cursor;
        for (offset, row) in rows.into_iter().enumerate() {
            let line = cursor.line + offset;
            if line > self.current_buffer().last_navigable_line() {
                let last = line - 1;
                let end = TextPosition::new(last, self.line_character_len(last));
                self.replace_range(TextRange::insertion(end), ending);
            }
            let contents = self.current_buffer().get(line).unwrap_or_default();
            let contents = trim_line_ending(&contents);
            let (range, mut inserted) = block_row_insertion(contents, column, &stops);
            let character = range.start + inserted.chars().count() + row.chars().count();
            let tab_rest = inserted.len();
            inserted.push_str(row);
            if range.end < contents.chars().count() || range.end > range.start {
                let padding = width.saturating_sub(display_width_with_tabs(row, 1));
                inserted.extend(std::iter::repeat_n(' ', padding));
            }
            if range.end > range.start {
                // The other half of the tab that the block splits.
                let tab = contents.chars().take(range.start).collect::<String>();
                let start = display_width_with_tabs(&tab, &stops);
                let rest = stops.advance(start).saturating_sub(tab_rest);
                inserted.extend(std::iter::repeat_n(' ', rest));
            }
            self.replace_range(
                TextRange::new(
                    TextPosition::new(line, range.start),
                    TextPosition::new(line, range.end),
                ),
                &inserted,
            );
            end = TextPosition::new(line, character);
        }
        self.move_to_insert_text_position(end);
    }
}

/// The class of a character in Vim's words. A word ends where the class changes.
fn word_class(character: char) -> u32 {
    const SPACE: u32 = 0;
    const PUNCTUATION: u32 = 1;
    const WORD: u32 = 2;
    const EMOJI: u32 = 3;
    match character {
        c if c.is_whitespace() => SPACE,
        c if c.is_ascii() => {
            if crate::unicode_utils::is_keyword_char(c) {
                WORD
            } else {
                PUNCTUATION
            }
        }
        '\u{80}'..='\u{ff}' if !character.is_alphanumeric() => PUNCTUATION,
        // Superscripts and subscripts, then general punctuation and symbols.
        '\u{2070}'..='\u{207f}' => 0x2070,
        '\u{2080}'..='\u{2094}' => 0x2080,
        '\u{2800}'..='\u{28ff}' => 0x2800,
        '\u{2000}'..='\u{206f}'
        | '\u{20a0}'..='\u{2998}'
        | '\u{2e00}'..='\u{2e7f}'
        | '\u{3001}'..='\u{3020}'
        | '\u{fe30}'..='\u{fe6b}'
        | '\u{ff00}'..='\u{ff0f}'
        | '\u{ff1a}'..='\u{ff20}'
        | '\u{ff3b}'..='\u{ff40}'
        | '\u{ff5b}'..='\u{ff65}' => PUNCTUATION,
        // Hiragana, Katakana, Chinese characters and Hangul.
        '\u{3040}'..='\u{309f}' => 0x3040,
        '\u{30a0}'..='\u{30ff}' => 0x30a0,
        '\u{3300}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}' => 0x4e00,
        '\u{ac00}'..='\u{d7a3}' => 0xac00,
        '\u{1f000}'..='\u{1faff}' => EMOJI,
        _ => WORD,
    }
}

/// How many characters precede the last word of `text` and the blanks behind it.
fn previous_word_start(text: &str) -> usize {
    use unicode_segmentation::UnicodeSegmentation as _;
    let mut start = text.chars().count();
    let mut word = 0;
    for grapheme in text.graphemes(true).rev() {
        let class = grapheme.chars().next().map_or(0, word_class);
        if word != 0 && class != word {
            break;
        }
        word = class;
        start -= grapheme.chars().count();
    }
    start
}

/// The characters to replace so that text starts at `column`, and the spaces before it.
/// The range is empty unless the column is inside a tab or a wide character.
fn block_row_insertion(
    line: &str,
    column: usize,
    stops: &TabStops,
) -> (std::ops::Range<usize>, String) {
    use unicode_segmentation::UnicodeSegmentation as _;
    let (mut width, mut character) = (0, 0);
    for grapheme in line.graphemes(true) {
        if width >= column {
            break;
        }
        let next = if grapheme == "\t" {
            width + stops.advance(width)
        } else {
            width + crate::unicode_utils::document_cell_width(grapheme).max(1)
        };
        if next > column && grapheme == "\t" {
            return (character..character + 1, " ".repeat(column - width));
        }
        width = next;
        character += grapheme.chars().count();
    }
    (
        character..character,
        " ".repeat(column.saturating_sub(width)),
    )
}

#[cfg(test)]
mod tests;
