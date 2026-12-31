use std::borrow::Cow;

use crate::{
    buffer::BufferId,
    editing::{CharRange, MotionResolver, SelectionSet},
    undo::{TextPosition, TextRange},
    unicode_utils::{
        column_to_grapheme_with_tabs, grapheme_len, grapheme_to_column_with_tabs, trim_line_ending,
    },
    window::WindowId,
};
use futures::future::BoxFuture;

use super::{
    insert_keys::Backwards, Action, Content, ContentKind, Editor, Mode, RenderBuffer, Runtime,
};

#[derive(Clone, Copy)]
struct Piece<'a> {
    text: &'a str,
    chars: usize,
}

/// What each of `cursors` gets from a register. A block has one row for each.
fn content_pieces(content: &Content, cursors: usize) -> Vec<Piece<'_>> {
    if content.kind != ContentKind::Blockwise {
        vec![Piece::new(&content.text); cursors]
    } else if content.multi_cursor_segments.is_empty() {
        content.text.lines().take(cursors).map(Piece::new).collect()
    } else {
        content
            .multi_cursor_segments
            .iter()
            .take(cursors)
            .map(|text| Piece::new(text))
            .collect()
    }
}

impl<'a> Piece<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            chars: text.chars().count(),
        }
    }
}

/// Cursors that meet go on as one, which has typed what the last one did.
fn join_cursors(
    ranges: Vec<CharRange>,
    typed: Vec<usize>,
    active: usize,
) -> (Vec<CharRange>, Vec<usize>, usize) {
    let active = ranges[..=active]
        .windows(2)
        .filter(|pair| pair[0] != pair[1])
        .count();
    let mut cursors: Vec<_> = ranges.into_iter().zip(typed).collect();
    cursors.dedup_by(|next, kept| {
        let meet = next.0 == kept.0;
        if meet {
            kept.1 = next.1;
        }
        meet
    });
    let (ranges, typed) = cursors.into_iter().unzip();
    (ranges, typed, active)
}

#[derive(Clone, Copy)]
enum Placement {
    Insert,
    Select,
    Paste(MultiCursorPasteAnchor),
    FirstLine,
}

impl Placement {
    fn range(self, start: usize, piece: Piece<'_>) -> CharRange {
        let offset = match self {
            Self::Select => return CharRange::new(start, start + piece.chars),
            Self::Insert => piece.chars,
            Self::Paste(MultiCursorPasteAnchor::Before) => 0,
            Self::Paste(MultiCursorPasteAnchor::After) => piece.chars.saturating_sub(1),
            Self::FirstLine if piece.text.starts_with("\r\n") => 2,
            Self::FirstLine => usize::from(piece.text.starts_with('\n')),
        };
        CharRange::new(start + offset, start + offset)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VerticalCursorDirection {
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MultiCursorMotion {
    Left,
    Right,
    WordForward,
    WordEnd,
    LineStart,
    LineEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MultiCursorSelection {
    anchor: usize,
    head: usize,
}

impl MultiCursorSelection {
    fn range(self, selection_end: Option<usize>) -> CharRange {
        let Some(selection_end) = selection_end else {
            return CharRange::new(self.head, self.head);
        };
        CharRange::new(self.anchor.min(self.head), selection_end)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MultiCursorPhase {
    Selecting,
    Inserting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MultiCursorInsertAnchor {
    Start,
    End,
    Replace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MultiCursorPasteAnchor {
    Before,
    After,
}

#[derive(Debug, Clone)]
pub(super) struct MultiCursorSession {
    buffer_id: BufferId,
    window_id: WindowId,
    revision: u64,
    phase: MultiCursorPhase,
    selections: SelectionSet,
    extend_selections: Option<Vec<MultiCursorSelection>>,
    occurrence_navigation: bool,
    /// How many characters each cursor has typed in this insertion, in the order of
    /// `selections`. A missing entry is zero.
    typed: Vec<usize>,
}

impl MultiCursorSession {
    fn belongs_to(&self, editor: &Editor) -> bool {
        self.buffer_id == editor.current_buffer().id()
            && Some(self.window_id) == editor.window_manager.active_stable_window_id()
            && self.revision == editor.current_buffer().revision()
    }

    pub(super) fn ranges_for_buffer(
        &self,
        editor: &Editor,
        buffer_id: BufferId,
        window_id: WindowId,
    ) -> Vec<TextRange> {
        if self.buffer_id != buffer_id
            || self.window_id != window_id
            || self.revision != editor.current_buffer().revision()
        {
            return Vec::new();
        }
        self.selections.text_ranges(editor.current_buffer())
    }
}

impl Editor {
    // These async paths are reached through the recursive action dispatcher. Boxing them here
    // keeps multi-cursor support from increasing every nested dispatch frame.
    #[inline(never)]
    pub(super) fn publish_multi_cursor_edit<'a>(
        &'a mut self,
        buffer: &'a mut RenderBuffer,
        runtime: &'a mut Runtime,
    ) -> BoxFuture<'a, anyhow::Result<()>> {
        Box::pin(async move {
            self.notify_change(runtime).await?;
            self.render(buffer)
        })
    }

    #[inline(never)]
    pub(super) fn execute_multi_cursor_action<'a>(
        &'a mut self,
        action: &'a Action,
        buffer: &'a mut RenderBuffer,
        runtime: &'a mut Runtime,
    ) -> BoxFuture<'a, anyhow::Result<()>> {
        Box::pin(async move {
            match action {
                Action::SelectNextOccurrence => match self.mode {
                    Mode::Visual => {
                        if self.select_next_occurrence_from_visual() {
                            self.execute_enter_mode(Mode::Normal, buffer, runtime)
                                .await?;
                            self.move_to_active_multi_cursor(false);
                        }
                    }
                    Mode::VisualLine | Mode::VisualBlock => {}
                    Mode::Normal | Mode::Insert | Mode::Command | Mode::Search => {
                        self.select_next_occurrence();
                    }
                },
                Action::AddCursorUp => {
                    self.add_vertical_cursor(VerticalCursorDirection::Up);
                }
                Action::AddCursorDown => {
                    self.add_vertical_cursor(VerticalCursorDirection::Down);
                }
                Action::ToggleMultiCursorExtendMode => self.toggle_multi_cursor_extend_mode(),
                Action::ExtendMultiSelectionLeft => {
                    self.extend_multi_cursor_selections(MultiCursorMotion::Left);
                }
                Action::ExtendMultiSelectionRight => {
                    self.extend_multi_cursor_selections(MultiCursorMotion::Right);
                }
                Action::ExtendMultiSelectionWordForward => {
                    self.extend_multi_cursor_selections(MultiCursorMotion::WordForward);
                }
                Action::ExtendMultiSelectionWordEnd => {
                    self.extend_multi_cursor_selections(MultiCursorMotion::WordEnd);
                }
                Action::ExtendMultiSelectionLineStart => {
                    self.extend_multi_cursor_selections(MultiCursorMotion::LineStart);
                }
                Action::ExtendMultiSelectionLineEnd => {
                    self.extend_multi_cursor_selections(MultiCursorMotion::LineEnd);
                }
                Action::InvertMultiSelection => self.invert_multi_cursor_selections(),
                Action::SelectPreviousOccurrence => self.select_previous_occurrence(),
                Action::SkipMultiSelection => self.skip_multi_cursor_occurrence(),
                Action::RemoveActiveMultiSelection => {
                    self.remove_active_multi_cursor_selection();
                }
                Action::ChangeMultiSelection => {
                    if self.begin_multi_cursor_insert(MultiCursorInsertAnchor::Replace) {
                        self.notify_change(runtime).await?;
                    }
                }
                Action::InsertAtMultiSelectionStart => {
                    self.begin_multi_cursor_insert(MultiCursorInsertAnchor::Start);
                }
                Action::AppendAtMultiSelectionEnd => {
                    self.begin_multi_cursor_insert(MultiCursorInsertAnchor::End);
                }
                Action::DeleteMultiSelection => {
                    if self.delete_multi_cursor_selections(/*preserve_register*/ false) {
                        self.notify_change(runtime).await?;
                    }
                }
                Action::DeleteMultiSelectionBlackHole => {
                    if self.delete_multi_cursor_selections(/*preserve_register*/ true) {
                        self.notify_change(runtime).await?;
                    }
                }
                Action::PasteAfterMultiSelection => {
                    let before = self.current_buffer().contents();
                    if self.paste_at_multi_cursors(MultiCursorPasteAnchor::After) {
                        self.notify_change(runtime).await?;
                        self.request_format_on_paste(&before).await;
                    }
                }
                Action::PasteBeforeMultiSelection => {
                    let before = self.current_buffer().contents();
                    if self.paste_at_multi_cursors(MultiCursorPasteAnchor::Before) {
                        self.notify_change(runtime).await?;
                        self.request_format_on_paste(&before).await;
                    }
                }
                Action::YankMultiSelection => {
                    self.yank_multi_cursor_selections();
                }
                Action::ClearMultiSelection => self.clear_multi_cursor(),
                _ => unreachable!("non-multi-cursor action reached multi-cursor dispatcher"),
            }
            self.render(buffer)?;
            Ok(())
        })
    }

    fn cursor_selections(&self) -> &SelectionSet {
        &self
            .multi_cursor
            .as_ref()
            .expect("current multi-cursor session")
            .selections
    }

    fn current_multi_cursor(&self) -> Option<&MultiCursorSession> {
        self.multi_cursor
            .as_ref()
            .filter(|session| session.belongs_to(self))
    }

    pub(super) fn has_multi_cursor_session(&self) -> bool {
        self.current_multi_cursor().is_some()
    }

    pub(super) fn can_navigate_multi_cursor_occurrences(&self) -> bool {
        self.current_multi_cursor().is_some_and(|session| {
            session.occurrence_navigation
                && session.phase == MultiCursorPhase::Selecting
                && session.selections.ranges().all(|range| !range.is_empty())
        })
    }

    pub(super) fn has_multi_cursor_selections(&self) -> bool {
        self.current_multi_cursor().is_some_and(|session| {
            session.phase == MultiCursorPhase::Selecting
                && session.selections.ranges().all(|range| !range.is_empty())
        })
    }

    pub(super) fn multi_cursor_is_extending(&self) -> bool {
        self.current_multi_cursor().is_some_and(|session| {
            session.phase == MultiCursorPhase::Selecting && session.extend_selections.is_some()
        })
    }

    pub(super) fn multi_cursor_is_inserting(&self) -> bool {
        self.current_multi_cursor()
            .is_some_and(|session| session.phase == MultiCursorPhase::Inserting)
    }

    /// The places where several cursors are inserting.
    pub(super) fn inserting_cursors(&self) -> Option<Vec<TextPosition>> {
        let buffer = self.current_buffer();
        self.multi_cursor_is_inserting().then(|| {
            let ranges = self.cursor_selections().ranges();
            ranges
                .map(|range| buffer.char_idx_to_position(range.start))
                .collect()
        })
    }

    /// Goes on at `cursors` after something else than the user has edited the file.
    pub(super) fn move_inserting_cursors(&mut self, cursors: &[TextPosition]) {
        let buffer = self.current_buffer();
        let revision = buffer.revision();
        // A line can be shorter now, such as without the spaces just typed at its end.
        let (ranges, lost): (Vec<_>, Vec<_>) = cursors
            .iter()
            .map(|cursor| {
                let start = buffer.position_to_char_idx(*cursor);
                let character = buffer.char_idx_to_position(start).character;
                (
                    CharRange::new(start, start),
                    cursor.character.saturating_sub(character),
                )
            })
            .unzip();
        let Some(session) = &mut self.multi_cursor else {
            return;
        };
        let mut typed = std::mem::take(&mut session.typed);
        typed.resize(ranges.len(), 0);
        for (typed, lost) in typed.iter_mut().zip(lost) {
            *typed = typed.saturating_sub(lost);
        }
        let (ranges, typed, active) =
            join_cursors(ranges, typed, session.selections.active_index());
        session.revision = revision;
        session.typed = typed;
        session.selections.replace_ranges(ranges, active);
        self.move_to_active_multi_cursor(true);
    }

    pub(super) fn clear_multi_cursor(&mut self) {
        self.multi_cursor = None;
    }

    pub(super) fn select_next_occurrence(&mut self) {
        if self.can_navigate_multi_cursor_occurrences() {
            let session = self
                .multi_cursor
                .as_mut()
                .expect("session was checked above");
            session.selections.select_next();
            self.refresh_multi_cursor_extend_selections();
        } else if self.has_collapsed_multi_cursor_session() {
            self.promote_multi_cursors_to_words();
        } else {
            let cursor = self.cursor_text_position();
            let Some(selections) = SelectionSet::from_cursor(
                self.current_buffer(),
                cursor,
                self.config.search.ignorecase,
                self.config.search.smartcase,
            ) else {
                self.multi_cursor = None;
                return;
            };
            if !self.begin_multi_cursor_occurrence_session(selections) {
                self.multi_cursor = None;
                return;
            }
        }

        self.move_to_active_multi_cursor(false);
    }

    fn select_next_occurrence_from_visual(&mut self) -> bool {
        let Some(selection) = self.selection else {
            return false;
        };
        let (x0, y0, x1, y1): (usize, usize, usize, usize) = selection.into();
        let start = TextPosition::new(y0, self.grapheme_to_char_on_line(x0, y0));
        let end = self.visual_selection_end_position(x1, y1);
        if start.line != end.line {
            self.set_legacy_message(Some(
                "multi-cursor occurrence selection requires a single-line Visual selection"
                    .to_string(),
            ));
            return false;
        }

        let range = CharRange::new(
            self.current_buffer().position_to_char_idx(start),
            self.current_buffer().position_to_char_idx(end),
        );
        let Some(mut selections) = SelectionSet::from_literal_range(
            self.current_buffer(),
            range,
            self.config.search.ignorecase,
            self.config.search.smartcase,
        ) else {
            return false;
        };
        selections.select_next();

        self.begin_multi_cursor_occurrence_session(selections)
    }

    fn begin_multi_cursor_occurrence_session(&mut self, selections: SelectionSet) -> bool {
        let buffer_id = self.current_buffer().id();
        let Some(window_id) = self.window_manager.active_stable_window_id() else {
            return false;
        };
        let revision = self.current_buffer().revision();
        let extend_selections = selections
            .ranges()
            .copied()
            .map(|range| self.multi_cursor_selection_from_range(range))
            .collect();
        self.multi_cursor = Some(MultiCursorSession {
            buffer_id,
            window_id,
            revision,
            phase: MultiCursorPhase::Selecting,
            extend_selections: Some(extend_selections),
            occurrence_navigation: true,
            typed: Vec::new(),
            selections,
        });
        true
    }

    fn has_collapsed_multi_cursor_session(&self) -> bool {
        self.current_multi_cursor().is_some_and(|session| {
            session.phase == MultiCursorPhase::Selecting
                && session.selections.ranges().all(|range| range.is_empty())
        })
    }

    fn promote_multi_cursors_to_words(&mut self) {
        let session = self
            .multi_cursor
            .as_ref()
            .expect("collapsed session was checked above");
        let active = session.selections.active_index();
        let ranges = session
            .selections
            .ranges()
            .map(|cursor| {
                let position = self.current_buffer().char_idx_to_position(cursor.start);
                SelectionSet::range_at_cursor(self.current_buffer(), position).unwrap_or(*cursor)
            })
            .collect::<Vec<_>>();
        let extend_selections = ranges
            .iter()
            .copied()
            .map(|range| self.multi_cursor_selection_from_range(range))
            .collect();
        let session = self
            .multi_cursor
            .as_mut()
            .expect("collapsed session was checked above");
        session.selections.replace_ranges(ranges, active);
        session.extend_selections = Some(extend_selections);
        session.occurrence_navigation = false;
    }

    pub(super) fn add_vertical_cursor(&mut self, direction: VerticalCursorDirection) {
        let compatible_session = self.current_multi_cursor().is_some_and(|session| {
            session.phase == MultiCursorPhase::Selecting
                && session.extend_selections.is_none()
                && session.selections.ranges().all(|range| range.is_empty())
        });
        if self.has_multi_cursor_session() && !compatible_session {
            return;
        }

        let (origin, origin_line, display_column) = if compatible_session {
            let session = self
                .multi_cursor
                .as_ref()
                .expect("compatible session was checked above");
            let origin = session.selections.active_range();
            let origin_line = self
                .current_buffer()
                .char_idx_to_position(origin.start)
                .line;
            let display_column = self.current_cursor_display_col();
            (origin, origin_line, display_column)
        } else {
            let position = self.cursor_text_position();
            let index = self.current_buffer().position_to_char_idx(position);
            (
                CharRange::new(index, index),
                position.line,
                self.current_cursor_display_col(),
            )
        };

        let Some(target) = self.vertical_cursor_target(origin_line, display_column, direction)
        else {
            return;
        };

        if compatible_session {
            let session = self
                .multi_cursor
                .as_mut()
                .expect("compatible session was checked above");
            session.selections.add_or_activate(target);
        } else {
            let buffer_id = self.current_buffer().id();
            let Some(window_id) = self.window_manager.active_stable_window_id() else {
                return;
            };
            let revision = self.current_buffer().revision();
            let Some(selections) = SelectionSet::from_ranges(vec![origin, target], 1) else {
                return;
            };
            self.multi_cursor = Some(MultiCursorSession {
                buffer_id,
                window_id,
                revision,
                phase: MultiCursorPhase::Selecting,
                selections,
                extend_selections: None,
                occurrence_navigation: false,
                typed: Vec::new(),
            });
        }

        self.move_to_active_multi_cursor(false);
    }

    fn vertical_cursor_target(
        &self,
        origin_line: usize,
        display_column: usize,
        direction: VerticalCursorDirection,
    ) -> Option<CharRange> {
        let last_line = self.current_buffer().len();
        let tab_width = self.active_tab_stops();
        let mut line_index = origin_line;

        loop {
            line_index = match direction {
                VerticalCursorDirection::Up => line_index.checked_sub(1)?,
                VerticalCursorDirection::Down => {
                    if line_index >= last_line {
                        return None;
                    }
                    line_index + 1
                }
            };
            let line = self.current_buffer().get(line_index)?;
            let line = trim_line_ending(&line);
            let grapheme = column_to_grapheme_with_tabs(line, display_column, tab_width);
            let exact_column =
                grapheme_to_column_with_tabs(line, grapheme, tab_width) == display_column;
            let cursor_exists = display_column == 0 || grapheme < grapheme_len(line);
            if !exact_column || !cursor_exists {
                continue;
            }

            let character = self.grapheme_to_char_on_line(grapheme, line_index);
            let index = self
                .current_buffer()
                .position_to_char_idx(TextPosition::new(line_index, character));
            return Some(CharRange::new(index, index));
        }
    }

    pub(super) fn toggle_multi_cursor_extend_mode(&mut self) {
        if !self.has_multi_cursor_session() {
            return;
        }
        if self.multi_cursor_is_extending() {
            self.collapse_multi_cursor_to_heads();
        } else {
            self.enter_multi_cursor_extend_mode();
        }
        self.move_to_active_multi_cursor(false);
    }

    pub(super) fn extend_multi_cursor_selections(&mut self, motion: MultiCursorMotion) {
        if !self.has_multi_cursor_session() {
            return;
        }
        if !self.multi_cursor_is_extending() {
            self.enter_multi_cursor_extend_mode();
        }

        let session = self
            .multi_cursor
            .as_ref()
            .expect("session was checked above");
        let active = session.selections.active_index();
        let mut selections = session
            .extend_selections
            .clone()
            .expect("extend mode requires oriented selections");
        for selection in &mut selections {
            selection.head = self.multi_cursor_motion_target(selection.head, motion);
        }
        let ranges = selections
            .iter()
            .map(|selection| {
                selection
                    .range(self.multi_cursor_grapheme_end(selection.anchor.max(selection.head)))
            })
            .collect();
        let session = self
            .multi_cursor
            .as_mut()
            .expect("session was checked above");
        session.selections.replace_ranges(ranges, active);
        session.extend_selections = Some(selections);
        session.occurrence_navigation = false;
        self.move_to_active_multi_cursor(false);
    }

    pub(super) fn invert_multi_cursor_selections(&mut self) {
        if !self.multi_cursor_is_extending() {
            return;
        }
        let session = self
            .multi_cursor
            .as_mut()
            .expect("extend session was checked above");
        for selection in session
            .extend_selections
            .as_mut()
            .expect("extend mode requires oriented selections")
        {
            std::mem::swap(&mut selection.anchor, &mut selection.head);
        }
        self.move_to_active_multi_cursor(false);
    }

    fn enter_multi_cursor_extend_mode(&mut self) {
        let session = self
            .multi_cursor
            .as_ref()
            .expect("multi-cursor extend requires a session");
        let active = session.selections.active_index();
        let ranges = session.selections.selected_ranges();
        let selections = ranges
            .iter()
            .map(|range| self.multi_cursor_selection_from_range(*range))
            .collect::<Vec<_>>();
        let ranges = selections
            .iter()
            .map(|selection| {
                selection
                    .range(self.multi_cursor_grapheme_end(selection.anchor.max(selection.head)))
            })
            .collect();
        let session = self
            .multi_cursor
            .as_mut()
            .expect("multi-cursor extend requires a session");
        session.selections.replace_ranges(ranges, active);
        session.extend_selections = Some(selections);
    }

    fn collapse_multi_cursor_to_heads(&mut self) {
        let session = self
            .multi_cursor
            .as_ref()
            .expect("multi-cursor collapse requires a session");
        let active = session.selections.active_index();
        let cursors = session
            .extend_selections
            .as_ref()
            .expect("extend mode requires oriented selections")
            .iter()
            .map(|selection| CharRange::new(selection.head, selection.head))
            .collect();
        let session = self
            .multi_cursor
            .as_mut()
            .expect("multi-cursor collapse requires a session");
        session.selections.replace_ranges(cursors, active);
        session.extend_selections = None;
        session.occurrence_navigation = false;
    }

    fn multi_cursor_motion_target(&self, index: usize, motion: MultiCursorMotion) -> usize {
        let position = self.current_buffer().char_idx_to_position(index);
        let line = position.line;
        let line_contents = self.current_buffer().get(line).unwrap_or_default();
        let line_contents = trim_line_ending(&line_contents);
        let line_graphemes = grapheme_len(line_contents);
        let current_grapheme = self.char_to_grapheme_on_line(position.character, line);
        let last_grapheme = line_graphemes.saturating_sub(1);
        let target = match motion {
            MultiCursorMotion::Left => current_grapheme.saturating_sub(1),
            MultiCursorMotion::Right => current_grapheme.saturating_add(1).min(last_grapheme),
            MultiCursorMotion::LineStart => 0,
            MultiCursorMotion::LineEnd => last_grapheme,
            MultiCursorMotion::WordForward | MultiCursorMotion::WordEnd => {
                let end = motion == MultiCursorMotion::WordEnd;
                let target = MotionResolver::new(self.current_buffer(), position)
                    .word_target(
                        /*count*/ 1, /*backward*/ false, end, /*big_word*/ false,
                    )
                    .filter(|target| target.line == line);
                return target
                    .map(|target| self.current_buffer().position_to_char_idx(target))
                    .unwrap_or_else(|| {
                        self.current_buffer()
                            .position_to_char_idx(TextPosition::new(
                                line,
                                self.grapheme_to_char_on_line(last_grapheme, line),
                            ))
                    });
            }
        };
        self.current_buffer()
            .position_to_char_idx(TextPosition::new(
                line,
                self.grapheme_to_char_on_line(target, line),
            ))
    }

    fn multi_cursor_grapheme_end(&self, index: usize) -> Option<usize> {
        let position = self.current_buffer().char_idx_to_position(index);
        let line_length = self.line_character_len(position.line);
        if position.character >= line_length {
            return None;
        }
        let grapheme = self.char_to_grapheme_on_line(position.character, position.line);
        let end = self.grapheme_to_char_on_line(grapheme + 1, position.line);
        Some(
            self.current_buffer()
                .position_to_char_idx(TextPosition::new(position.line, end)),
        )
    }

    fn multi_cursor_selection_from_range(&self, range: CharRange) -> MultiCursorSelection {
        if range.is_empty() {
            return MultiCursorSelection {
                anchor: range.start,
                head: range.start,
            };
        }
        let head = self.before_multi_cursor(range.end);
        MultiCursorSelection {
            anchor: range.start,
            head,
        }
    }

    fn refresh_multi_cursor_extend_selections(&mut self) {
        let Some(ranges) = self
            .multi_cursor
            .as_ref()
            .map(|session| session.selections.selected_ranges())
        else {
            return;
        };
        let selections = ranges
            .into_iter()
            .map(|range| self.multi_cursor_selection_from_range(range))
            .collect();
        self.multi_cursor
            .as_mut()
            .expect("multi-cursor session was checked above")
            .extend_selections = Some(selections);
    }

    pub(super) fn select_previous_occurrence(&mut self) {
        if !self.can_navigate_multi_cursor_occurrences() {
            self.multi_cursor = None;
            return;
        }
        let session = self
            .multi_cursor
            .as_mut()
            .expect("session was checked above");
        session.selections.select_previous();
        self.refresh_multi_cursor_extend_selections();
        self.move_to_active_multi_cursor(false);
    }

    pub(super) fn skip_multi_cursor_occurrence(&mut self) {
        if !self.can_navigate_multi_cursor_occurrences() {
            self.multi_cursor = None;
            return;
        }
        let session = self
            .multi_cursor
            .as_mut()
            .expect("session was checked above");
        session.selections.skip_active();
        self.refresh_multi_cursor_extend_selections();
        self.move_to_active_multi_cursor(false);
    }

    pub(super) fn remove_active_multi_cursor_selection(&mut self) {
        if !self.can_navigate_multi_cursor_occurrences() {
            self.multi_cursor = None;
            return;
        }
        let retained_selection = self
            .multi_cursor
            .as_mut()
            .expect("session was checked above")
            .selections
            .remove_active();
        if !retained_selection {
            self.multi_cursor = None;
            return;
        }
        self.refresh_multi_cursor_extend_selections();
        self.move_to_active_multi_cursor(false);
    }

    pub(super) fn begin_multi_cursor_insert(&mut self, anchor: MultiCursorInsertAnchor) -> bool {
        if !self.has_multi_cursor_session() {
            self.multi_cursor = None;
            return false;
        }
        let ranges = self.cursor_selections().selected_ranges();
        if ranges.is_empty() {
            return false;
        }

        let label = match anchor {
            MultiCursorInsertAnchor::Start => "multi-cursor insert",
            MultiCursorInsertAnchor::End => "multi-cursor append",
            MultiCursorInsertAnchor::Replace => "multi-cursor change",
        };
        self.begin_transaction(label);
        match anchor {
            MultiCursorInsertAnchor::Start => {
                self.collapse_multi_cursor_ranges(&ranges, |range| range.start);
            }
            MultiCursorInsertAnchor::End => {
                self.collapse_multi_cursor_ranges(&ranges, |range| range.end);
            }
            MultiCursorInsertAnchor::Replace => self.replace_multi_cursor_targets(ranges, ""),
        }
        if let Some(session) = self.multi_cursor.as_mut() {
            session.phase = MultiCursorPhase::Inserting;
            session.typed.clear();
        }
        self.mode = super::Mode::Insert;
        self.insert_entry_cursor = None;
        self.insertion_stop = None;
        self.generated_indent = None;
        self.move_to_active_multi_cursor(true);
        true
    }

    fn collapse_multi_cursor_ranges(
        &mut self,
        ranges: &[CharRange],
        position: impl Fn(CharRange) -> usize,
    ) {
        let session = self
            .multi_cursor
            .as_mut()
            .expect("multi-cursor collapse requires a session");
        let active = session.selections.active_index();
        let cursors = ranges
            .iter()
            .map(|range| {
                let position = position(*range);
                CharRange::new(position, position)
            })
            .collect();
        session.selections.replace_ranges(cursors, active);
        session.extend_selections = None;
        session.occurrence_navigation = false;
    }

    pub(super) fn insert_at_multi_cursors(&mut self, text: &str) -> bool {
        if !self.multi_cursor_is_inserting() {
            return false;
        }
        let targets = self.cursor_selections().selected_ranges();
        self.replace_multi_cursor_targets(targets, text);
        self.move_to_active_multi_cursor(true);
        true
    }

    /// Inserts a register at every cursor, as a paste divides it.
    pub(super) fn insert_register_at_multi_cursors(&mut self, content: &Content) {
        let targets = self.cursor_selections().selected_ranges();
        let pieces = content_pieces(content, targets.len());
        self.apply_multi_cursor_replacements(targets, pieces, Placement::Insert);
        self.move_to_active_multi_cursor(true);
    }

    /// Deletes before every cursor. Each one stops once where its own typed text starts.
    pub(super) fn delete_backwards_at_multi_cursors(&mut self, kind: Backwards) {
        let typed = self
            .current_multi_cursor()
            .map_or(&[][..], |session| &session.typed);
        let buffer = self.current_buffer();
        let targets = self
            .cursor_selections()
            .ranges()
            .enumerate()
            .map(|(index, cursor)| {
                let end = cursor.start;
                let typed = typed.get(index).copied().unwrap_or_default();
                let start = buffer.char_idx_to_position(end.saturating_sub(typed));
                let target = self
                    .backwards_target(kind, buffer.char_idx_to_position(end), Some(start))
                    .map_or(end, |target| buffer.position_to_char_idx(target));
                CharRange::new(target, end)
            })
            .collect();
        self.replace_multi_cursor_targets(targets, "");
        self.move_to_active_multi_cursor(true);
    }

    pub(super) fn delete_before_multi_cursors(&mut self) -> bool {
        if !self.multi_cursor_is_inserting() {
            return false;
        }
        let targets = self
            .cursor_selections()
            .ranges()
            .map(|cursor| CharRange::new(self.before_multi_cursor(cursor.start), cursor.start))
            .collect();
        self.replace_multi_cursor_targets(targets, "");
        self.move_to_active_multi_cursor(true);
        true
    }

    pub(super) fn finish_multi_cursor_insert(&mut self) -> bool {
        if !self.multi_cursor_is_inserting() {
            return false;
        }
        self.mode = super::Mode::Normal;
        self.insert_entry_cursor = None;
        self.insertion_stop = None;
        self.commit_transaction(self.cursor_snapshot());
        self.cancel_transaction_if_empty();
        if let Some(session) = self.multi_cursor.as_mut() {
            session.phase = MultiCursorPhase::Selecting;
            session.extend_selections = None;
        }
        self.move_to_active_multi_cursor(false);
        true
    }

    pub(super) fn delete_multi_cursor_selections(&mut self, preserve_register: bool) -> bool {
        if !self.has_multi_cursor_selections() {
            return false;
        }
        let targets = self.cursor_selections().selected_ranges();
        self.begin_transaction("delete multi-cursor selections");
        if !preserve_register {
            let deleted = self.text_at_multi_cursor_ranges(&targets);
            self.set_default_register(Content::multi_cursor_blockwise(deleted));
        }
        self.replace_multi_cursor_targets(targets, "");
        self.move_to_active_multi_cursor(false);
        self.commit_transaction(self.cursor_snapshot());
        true
    }

    fn text_at_multi_cursor_ranges(&self, ranges: &[CharRange]) -> Vec<String> {
        let buffer = self.current_buffer();
        ranges
            .iter()
            .map(|range| buffer.text_in_range(range.text_range(buffer)))
            .collect()
    }

    pub(super) fn yank_multi_cursor_selections(&mut self) -> bool {
        if !self.has_multi_cursor_selections() {
            return false;
        }
        let ranges = self.cursor_selections().selected_ranges();
        let yanked = self.text_at_multi_cursor_ranges(&ranges);
        self.set_default_register(Content::multi_cursor_blockwise(yanked));
        self.collapse_multi_cursor_ranges(&ranges, |range| range.start);
        self.move_to_active_multi_cursor(false);
        true
    }

    pub(super) fn paste_at_multi_cursors(&mut self, anchor: MultiCursorPasteAnchor) -> bool {
        if !self.has_multi_cursor_session() {
            return false;
        }
        let extending = self.multi_cursor_is_extending();
        let Some(content) = self.registers.get(&super::DEFAULT_REGISTER).cloned() else {
            return false;
        };
        let targets = self.cursor_selections().selected_ranges();
        if targets.is_empty() || content.text.is_empty() {
            return false;
        }

        if content.kind == ContentKind::Linewise {
            return self.paste_linewise_at_multi_cursors(targets, &content);
        }

        let selecting = targets.iter().any(|range| !range.is_empty());
        let replacements = content_pieces(&content, targets.len());
        self.begin_transaction("paste at multi-cursors");
        if selecting {
            self.apply_multi_cursor_replacements(targets, replacements, Placement::Select);
        } else {
            let insertion_targets = targets
                .iter()
                .map(|range| {
                    let cursor = self.normal_multi_cursor_index(range.start);
                    let insertion = match anchor {
                        MultiCursorPasteAnchor::Before => cursor,
                        MultiCursorPasteAnchor::After => {
                            self.multi_cursor_grapheme_end(cursor).unwrap_or(cursor)
                        }
                    };
                    CharRange::new(insertion, insertion)
                })
                .collect();
            self.apply_multi_cursor_replacements(
                insertion_targets,
                replacements,
                Placement::Paste(anchor),
            );
        }
        if selecting && extending {
            self.refresh_multi_cursor_extend_selections();
        }
        self.move_to_active_multi_cursor(false);
        self.commit_transaction(self.cursor_snapshot());
        self.cancel_transaction_if_empty();
        true
    }

    fn paste_linewise_at_multi_cursors(
        &mut self,
        targets: Vec<CharRange>,
        content: &Content,
    ) -> bool {
        let lines = trim_line_ending(&content.text);
        if lines.is_empty() {
            return false;
        }
        let selecting = targets.iter().any(|range| !range.is_empty());
        let active = self.cursor_selections().active_index();
        let source_lines = targets
            .iter()
            .map(|range| self.current_buffer().char_idx_to_position(range.start).line)
            .collect::<Vec<_>>();
        let active_source_line = source_lines.get(active).copied();
        let last = self.current_buffer().len();
        let prefixed = format!("{}{lines}", self.line_ending_near(last));
        let suffixed = &content.text;
        let prefix = Piece::new(&prefixed);
        let suffix = Piece::new(suffixed);
        let mut replacements = Vec::with_capacity(targets.len());
        let unterminated = self
            .current_buffer()
            .get(last)
            .is_some_and(|line| !line.ends_with('\n'));
        let insertion_targets = source_lines
            .iter()
            .map(|&line| {
                if line == last && unterminated {
                    replacements.push(prefix);
                    let end = self.current_buffer().char_len();
                    CharRange::new(end, end)
                } else {
                    replacements.push(suffix);
                    let start = self
                        .current_buffer()
                        .position_to_char_idx(crate::undo::TextPosition::new(line + 1, 0));
                    CharRange::new(start, start)
                }
            })
            .collect();

        self.begin_transaction("paste lines at multi-cursors");
        self.apply_multi_cursor_replacements(insertion_targets, replacements, Placement::FirstLine);
        if selecting {
            let updated = self.cursor_selections().selected_ranges();
            let mut retained_lines = Vec::new();
            let mut retained = Vec::new();
            let mut active = 0;
            for (source_line, range) in source_lines.into_iter().zip(updated) {
                if retained_lines.contains(&source_line) {
                    continue;
                }
                if Some(source_line) == active_source_line {
                    active = retained.len();
                }
                retained_lines.push(source_line);
                retained.push(range);
            }
            self.multi_cursor
                .as_mut()
                .expect("multi-cursor replacement requires a session")
                .selections
                .replace_ranges(retained, active);
        }
        self.move_to_active_multi_cursor(false);
        self.commit_transaction(self.cursor_snapshot());
        true
    }

    fn before_multi_cursor(&self, index: usize) -> usize {
        let buffer = self.current_buffer();
        let pos = buffer.char_idx_to_position(index);
        let before = if pos.character == 0 {
            if pos.line == 0 {
                return 0;
            }
            TextPosition::new(pos.line - 1, usize::MAX)
        } else {
            let grapheme = self.char_to_grapheme_on_line(pos.character, pos.line);
            TextPosition::new(
                pos.line,
                self.grapheme_to_char_on_line(grapheme.saturating_sub(1), pos.line),
            )
        };
        buffer.position_to_char_idx(before)
    }

    fn normal_multi_cursor_index(&self, index: usize) -> usize {
        let position = self.current_buffer().char_idx_to_position(index);
        let line_len = self.line_character_len(position.line);
        if line_len == 0 {
            return self
                .current_buffer()
                .position_to_char_idx(TextPosition::new(position.line, 0));
        }
        let after = self
            .current_buffer()
            .position_to_char_idx(TextPosition::new(
                position.line,
                (position.character + 1).min(line_len),
            ));
        self.before_multi_cursor(after)
    }

    fn replace_multi_cursor_targets(&mut self, targets: Vec<CharRange>, text: &str) {
        self.apply_multi_cursor_replacements(
            targets,
            std::iter::repeat(Piece::new(text)),
            Placement::Insert,
        );
    }

    fn apply_multi_cursor_replacements<'a>(
        &mut self,
        targets: Vec<CharRange>,
        pieces: impl IntoIterator<Item = Piece<'a>>,
        placement: Placement,
    ) {
        let selected = self.cursor_selections().active_index();
        let pieces: Vec<_> = pieces.into_iter().take(targets.len()).collect();
        let put_ending = pieces
            .iter()
            .find_map(|piece| self.put_line_ending(piece.text));
        let mut pieces = pieces.into_iter();
        let mut order = targets
            .iter()
            .copied()
            .enumerate()
            .map(|(index, range)| (index, range, pieces.next()))
            .collect::<Vec<_>>();
        order.sort_by_key(|(_, range, _)| range.start);
        // A target that starts before its cursor deletes what that cursor has typed.
        let mut typed: Vec<usize> = self
            .current_multi_cursor()
            .map_or_else(Vec::new, |session| {
                session
                    .selections
                    .ranges()
                    .zip(&targets)
                    .enumerate()
                    .map(|(index, (cursor, target))| {
                        let typed = session.typed.get(index).copied().unwrap_or_default();
                        typed.saturating_sub(cursor.start.saturating_sub(target.start))
                    })
                    .collect()
            });
        let mut updated = targets;
        let mut edits = Vec::with_capacity(order.len());
        let mut shift = 0isize;
        let mut covered = 0;
        for (index, range, piece) in order {
            // Consume each source scalar once even if selections overlap.
            // Every supplied paste segment still has its own output position.
            let target = CharRange::new(range.start.max(covered), range.end.max(covered));
            let start = target.start.saturating_add_signed(shift);
            if let Some(piece) = piece {
                covered = target.end;
                let target_range = target.text_range(self.current_buffer());
                let text = match (placement, put_ending) {
                    (Placement::Insert, _) => {
                        self.with_line_ending_near(piece.text, target_range.start.line)
                    }
                    (_, Some(ending)) => super::set_line_ending(piece.text, ending),
                    (_, None) => Cow::Borrowed(piece.text),
                };
                let piece = Piece::new(&text);
                updated[index] = placement.range(start, piece);
                if let Some(typed) = typed.get_mut(index) {
                    *typed += piece.chars;
                }
                shift += piece.chars as isize - (target.end - target.start) as isize;
                edits.push((target_range, text));
            } else {
                // A short block register leaves the unmatched source intact.
                updated[index] = CharRange::new(start, start + (target.end - target.start));
            }
        }
        for (range, text) in edits.into_iter().rev() {
            self.replace_range(range, &text);
        }
        // The inserted scalars may compose with their neighbors. Resolve
        // normal-mode paste carets against the final grapheme boundaries.
        if matches!(placement, Placement::Paste(_)) && !self.current_buffer().is_ascii() {
            for range in &mut updated {
                let pos = self.current_buffer().char_idx_to_position(range.start);
                if pos.character < self.line_character_len(pos.line) {
                    let start = self.before_multi_cursor(range.start + 1);
                    *range = CharRange::new(start, start);
                }
            }
        }
        let mut active = selected;
        if matches!(placement, Placement::Insert) {
            (updated, typed, active) = join_cursors(updated, typed, selected);
        }
        let revision = self.current_buffer().revision();
        let session = self
            .multi_cursor
            .as_mut()
            .expect("current multi-cursor session");
        session.revision = revision;
        session.typed = typed;
        session.selections.replace_ranges(updated, active);
        session.extend_selections = None;
        session.occurrence_navigation = false;
    }

    fn move_to_active_multi_cursor(&mut self, insert: bool) {
        let Some((range, extend_head)) = self.current_multi_cursor().map(|session| {
            let range = session.selections.active_range();
            let active = session.selections.active_index();
            let extend_head = session
                .extend_selections
                .as_ref()
                .and_then(|selections| selections.get(active))
                .map(|selection| selection.head);
            (range, extend_head)
        }) else {
            return;
        };
        let index = if let Some(head) = extend_head {
            head
        } else if insert || range.is_empty() {
            range.end
        } else {
            self.before_multi_cursor(range.end)
        };
        let position = self.current_buffer().char_idx_to_position(index);
        if insert {
            self.move_to_insert_text_position(position);
        } else {
            self.move_to_text_position(position);
        }
        self.refresh_cursor_goal();
    }

    pub(super) fn multi_cursor_render_ranges(
        &self,
        buffer_id: BufferId,
        window_id: WindowId,
    ) -> Vec<(TextRange, bool)> {
        self.multi_cursor
            .as_ref()
            .map(|session| {
                let collapsed = session.phase == MultiCursorPhase::Inserting
                    || session.selections.ranges().all(|range| range.is_empty());
                session
                    .ranges_for_buffer(self, buffer_id, window_id)
                    .into_iter()
                    .map(|range| (range, collapsed))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn multi_cursor_status_label(&self) -> Option<String> {
        #[cfg(feature = "helix")]
        if self.config.editing_model == crate::config::EditingModel::Helix
            && self.panel_manager.focused_panel_id().is_none()
            && matches!(self.mode, Mode::Insert | Mode::Normal)
        {
            return self.felix_status();
        }
        let session = self.current_multi_cursor()?;
        let (current, total) = session.selections.active_selection();
        let mode = match session.phase {
            MultiCursorPhase::Selecting => "MULTI",
            MultiCursorPhase::Inserting => "MULTI-I",
        };
        Some(format!("{mode} {current}/{total}"))
    }
}
