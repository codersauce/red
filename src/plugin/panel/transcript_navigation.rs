//! Finding the way in a long transcript: the question pinned above its answer, the
//! banner that leads back to the live end, and the jumps behind both.
//!
//! The two overlays lie over the text, so nothing moves when they come and go.
//! [`TranscriptWindow`] alone decides which rows they cover. Drawing, clicks, drags,
//! paging and everything that scrolls to a line ask it.

use std::ops::Range;

use super::*;
use crate::unicode_utils::{truncate_display_width_with_marker, TruncationSide};

#[cfg(test)]
mod tests;

/// Below these sizes the pinned question would take too much of the text.
const PINNED_MIN_ROWS: usize = 6;
const PINNED_MIN_WIDTH: usize = 24;
/// Leaves a line for the cursor beside the banner.
const BANNER_MIN_ROWS: usize = 3;
/// Columns between a question card's edge and its text.
const CARD_INDENT: usize = 2;

/// Where a jump in the transcript goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TranscriptJump {
    /// The first line of the answer in the window or, from there, of the one before.
    Answer,
    /// The end of the transcript, following it from then on.
    Latest,
}

/// The keys that are bound to the jumps, as the overlays and the shortcut help name them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TranscriptJumpKeys {
    pub answer: Option<String>,
    pub latest: Option<String>,
}

impl TranscriptJumpKeys {
    pub(super) fn actions(&self) -> impl Iterator<Item = UiAction> + '_ {
        [
            ("transcript-answer", &self.answer, "start of answer"),
            ("transcript-latest", &self.latest, "jump to bottom"),
        ]
        .into_iter()
        .filter_map(|(id, key, label)| {
            Some(UiAction::new(id, key.as_deref()?, label).with_group("Navigation"))
        })
    }
}

/// A question that was sent, and the first row of what the agent answered.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Turn {
    block_index: usize,
    question: Range<usize>,
    answer: Option<usize>,
}

impl TextPanelLayout {
    /// Queued messages have no turn yet, so they are neither questions nor answers.
    fn turns(&self) -> impl DoubleEndedIterator<Item = Turn> + '_ {
        let sent = self
            .prompt_cards
            .iter()
            .filter(|card| !card.queued)
            .collect::<Vec<_>>();
        (0..sent.len()).map(move |index| {
            let card = sent[index];
            let end = sent
                .get(index + 1)
                .map_or(self.rendered.len(), |next| next.rows.start);
            let answer = (card.rows.end..end).find(|row| {
                !self.rendered[*row].is_empty()
                    && !self.prompt_cards.iter().any(|card| card.rows.contains(row))
            });
            Turn {
                block_index: card.block_index,
                question: card.rows.clone(),
                answer,
            }
        })
    }

    /// The turn at `row`, once its question has scrolled out of sight above it.
    fn turn_above(&self, row: usize) -> Option<Turn> {
        self.turns()
            .rev()
            .find(|turn| turn.question.start <= row)
            // The card's last row is only its lower edge.
            .filter(|turn| turn.answer.is_some() && row + 1 >= turn.question.end)
    }
}

/// The rows of the transcript that are in the window, and what covers them.
pub(super) struct TranscriptWindow<'a> {
    panel: &'a TextPanel,
    layout: &'a TextPanelLayout,
    scroll: usize,
    rows: usize,
    width: usize,
}

/// The label over the last row, in columns of the panel's content.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Banner {
    screen_row: usize,
    columns: Range<usize>,
    text: String,
}

impl<'a> TranscriptWindow<'a> {
    fn new(
        panel: &'a TextPanel,
        layout: &'a TextPanelLayout,
        scroll: usize,
        rows: usize,
        panel_width: usize,
    ) -> Self {
        Self {
            panel,
            layout,
            scroll,
            rows,
            width: TextPanelContentMetrics::new(panel_width).width,
        }
    }

    /// The transcript rows that no overlay covers. Anything the user is looking for
    /// is scrolled into these.
    pub(super) fn clear_rows(&self) -> Range<usize> {
        let end = self.scroll + self.rows;
        self.scroll + usize::from(self.pinned_turn().is_some())
            ..end - usize::from(self.has_banner())
    }

    /// The rows on the screen between the pinned question and the banner.
    fn rows_between_overlays(&self, keys: &TranscriptJumpKeys) -> Range<usize> {
        let end = self.banner(keys).map_or(self.rows, |it| it.screen_row);
        usize::from(self.pinned().is_some())..end
    }

    /// How far a page goes. A row that an overlay covers now must not come to lie under
    /// the other one, so this allows for both, wherever the page ends.
    pub(super) fn page_rows(&self) -> usize {
        let pinned = self.can_pin() && self.layout.turns().any(|turn| turn.answer.is_some());
        let banner = self.can_show_banner() && self.rows < self.layout.rendered.len();
        (self.rows - usize::from(pinned && banner) - usize::from(banner)).max(1)
    }

    /// The scroll position that shows an answer from its first row on, below the pinned
    /// question if there is room for one.
    fn answer_scroll(&self, answer: usize) -> usize {
        answer - usize::from(self.can_pin())
    }

    /// The scroll position that brings `row`, which is in the window, out from under
    /// an overlay.
    fn scroll_to_clear(&self, row: usize) -> usize {
        let clear = self.clear_rows();
        if row < clear.start {
            self.scroll.saturating_sub(clear.start - row)
        } else {
            self.scroll + (row + 1).saturating_sub(clear.end)
        }
    }

    /// The transcript row for a pointer at `screen_row`. Under an overlay that is the
    /// nearest row beside it.
    pub(super) fn row_at(
        &self,
        screen_row: usize,
        column: usize,
        keys: &TranscriptJumpKeys,
    ) -> usize {
        let screen_row = if screen_row == 0 && self.pinned().is_some() {
            1
        } else if self.banner(keys).is_some_and(|banner| {
            banner.screen_row == screen_row && banner.columns.contains(&column)
        }) {
            screen_row.saturating_sub(1)
        } else {
            screen_row
        };
        self.scroll + screen_row
    }

    fn jump_at(
        &self,
        screen_row: usize,
        column: usize,
        keys: &TranscriptJumpKeys,
    ) -> Option<OverlayPress> {
        if screen_row == 0 {
            if let Some(answer) = self.pinned().and_then(|turn| turn.answer) {
                return Some(OverlayPress::Answer(answer));
            }
        }
        let banner = self.banner(keys)?;
        (banner.screen_row == screen_row && banner.columns.contains(&column))
            .then_some(OverlayPress::Latest)
    }

    /// The question to pin. It gives way in the rare case that the transcript cursor
    /// is on its row, for example because the text above became shorter.
    fn pinned(&self) -> Option<Turn> {
        (self.cursor_row() != Some(self.scroll))
            .then(|| self.pinned_turn())
            .flatten()
    }

    fn pinned_turn(&self) -> Option<Turn> {
        self.can_pin()
            .then(|| self.layout.turn_above(self.scroll))
            .flatten()
    }

    fn can_pin(&self) -> bool {
        self.panel.temporary_context.is_none()
            && self.rows >= PINNED_MIN_ROWS
            && self.width >= PINNED_MIN_WIDTH
    }

    fn can_show_banner(&self) -> bool {
        self.panel.temporary_context.is_none() && self.rows >= BANNER_MIN_ROWS
    }

    fn has_banner(&self) -> bool {
        self.can_show_banner() && self.scroll + self.rows < self.layout.rendered.len()
    }

    fn banner(&self, keys: &TranscriptJumpKeys) -> Option<Banner> {
        if !self.has_banner() {
            return None;
        }
        let what = if self.panel.answer_size() > self.panel.seen_answer_size.get() {
            "New output"
        } else {
            "Jump to bottom"
        };
        let labels = match keys.latest.as_deref() {
            Some(key) => [format!(" {what} · {key} ↓ "), format!(" ↓ {key} ")],
            None => [format!(" {what} ↓ "), " ↓ ".to_string()],
        };
        let text = labels
            .into_iter()
            .find(|label| display_width(label) + 2 <= self.width)?;
        let width = display_width(&text);
        let start = (self.width - width) / 2;
        let last = self.rows - 1;
        // A click can put the cursor on the last row. Its line has to stay readable.
        let covers_cursor = self.cursor_row() == Some(self.scroll + last);
        Some(Banner {
            screen_row: last - usize::from(covers_cursor),
            columns: start..start + width,
            text,
        })
    }

    fn cursor_row(&self) -> Option<usize> {
        let scrollback = &self.panel.scrollback;
        if !scrollback.focused {
            return None;
        }
        self.layout
            .position(scrollback.cursor)
            .map(|(row, _, _)| row)
    }

    /// Paints the overlays. `position` is the first cell of the transcript's content.
    fn render(
        &self,
        buffer: &mut RenderBuffer,
        position: Point,
        keys: &TranscriptJumpKeys,
        theme: &Theme,
    ) {
        let palette = text_panel_palette(theme, &self.panel.config);
        if let Some(turn) = self.pinned() {
            self.render_question(buffer, position, &turn, keys, theme, &palette);
        }
        if let Some(banner) = self.banner(keys) {
            let style = Style {
                fg: palette.surface.bg,
                bg: palette.primary.fg,
                ..Style::default()
            };
            buffer.set_text(
                position.x + banner.columns.start,
                position.y + banner.screen_row,
                &banner.text,
                &style,
            );
        } else if self.panel.temporary_context.is_none() {
            // The end is on the screen, so everything written so far has been seen.
            self.panel.seen_answer_size.set(self.panel.answer_size());
        }
    }

    fn render_question(
        &self,
        buffer: &mut RenderBuffer,
        position: Point,
        turn: &Turn,
        keys: &TranscriptJumpKeys,
        theme: &Theme,
        palette: &TextPanelPalette,
    ) {
        let selected = self.panel.selected_prompt(self.layout) == Some(turn.block_index);
        let card = text_panel_prompt_palette(theme, palette, selected);
        buffer.set_text(
            position.x + 1,
            position.y,
            &" ".repeat(self.width - 2),
            &card.content.surface,
        );
        render_prompt_rails(buffer, position, self.width, "│", &card.edge);

        let text_end = self.width - CARD_INDENT;
        let key = keys.answer.as_deref().unwrap_or_default();
        let key_start = text_end.saturating_sub(display_width(key));
        buffer.set_text(
            position.x + key_start,
            position.y,
            key,
            &card.content.accent,
        );
        // Two blank columns keep the question apart from the key.
        let gap = if key.is_empty() { 0 } else { 2 };
        let question = truncate_display_width_with_marker(
            &self.panel.question_line(turn.block_index, self.width),
            key_start.saturating_sub(CARD_INDENT + gap),
            "…",
            TruncationSide::Right,
        );
        buffer.set_text(
            position.x + CARD_INDENT,
            position.y,
            &question,
            &card.content.primary,
        );
    }
}

/// What a click on an overlay does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OverlayPress {
    /// Shows the pinned question's answer from this row on.
    Answer(usize),
    Latest,
}

impl TextPanel {
    pub(super) fn transcript_window<'a>(
        &'a self,
        layout: &'a TextPanelLayout,
        panel_height: usize,
        width: usize,
    ) -> TranscriptWindow<'a> {
        let rows = self.visible_rows(panel_height, width);
        let scroll = self
            .viewport
            .visible_offset(layout.rendered.len().saturating_sub(rows));
        TranscriptWindow::new(self, layout, scroll, rows, width)
    }

    /// Scrolls no further than needed to show `row` beside the overlays.
    pub(super) fn reveal_transcript_row(
        &mut self,
        layout: &TextPanelLayout,
        row: usize,
        panel_height: usize,
        width: usize,
    ) {
        let rows = self.visible_rows(panel_height, width);
        self.viewport.reveal(row, rows);
        let scroll = TranscriptWindow::new(self, layout, self.viewport.offset(), rows, width)
            .scroll_to_clear(row);
        self.viewport.restore(
            scroll.min(layout.rendered.len().saturating_sub(rows)),
            false,
        );
        self.scroll = self.viewport.offset();
        self.follow_tail = false;
    }

    /// The first row in the window that the pinned question leaves readable.
    pub(super) fn first_clear_row(&self, layout: &TextPanelLayout) -> usize {
        self.scroll + usize::from(layout.turn_above(self.scroll).is_some())
    }

    fn jump(&mut self, jump: TranscriptJump, panel_height: usize, width: usize) {
        self.cancel_transcript_search();
        match jump {
            TranscriptJump::Answer => {
                let layout = self.layout(width);
                let window = self.transcript_window(&layout, panel_height, width);
                let scroll = window.scroll;
                let answer = layout
                    .turns()
                    .rev()
                    .filter_map(|turn| turn.answer)
                    .find(|answer| window.answer_scroll(*answer) < scroll);
                match answer {
                    Some(answer) => self.show_answer(&layout, answer, panel_height, width),
                    // Already there. Hold the text still while more of it arrives.
                    None => {
                        self.viewport.restore(scroll, false);
                        self.scroll = scroll;
                        self.follow_tail = false;
                    }
                }
            }
            TranscriptJump::Latest => {
                self.move_scrollback(TextPanelMotion::Bottom, 1, panel_height, width);
                self.scrollback.initialized = !self.blocks.is_empty();
                self.scroll_to_bottom(panel_height, width);
            }
        }
    }

    /// Scrolls to an answer's first row and leaves the text still from then on.
    fn show_answer(
        &mut self,
        layout: &TextPanelLayout,
        answer: usize,
        panel_height: usize,
        width: usize,
    ) {
        let window = self.transcript_window(layout, panel_height, width);
        let last = layout.rendered.len().saturating_sub(window.rows);
        let scroll = window.answer_scroll(answer).min(last);
        self.viewport.restore(scroll, false);
        self.scroll = self.viewport.offset();
        self.follow_tail = false;
        // The transcript cursor comes along, also for when the transcript is focused next.
        if let Some(offset) = layout.offset_at_or_after(answer, 0) {
            self.scrollback.cursor = offset;
            self.scrollback.initialized = true;
            self.scrollback.preferred_column = None;
            self.selected_link = None;
        }
    }

    /// How much the agent has written. It only has to grow when an answer does.
    fn answer_size(&self) -> usize {
        self.blocks
            .iter()
            .filter(|block| block.kind == TextPanelBlockKind::Agent)
            .map(|block| block.text.len())
            .sum()
    }

    /// The question on one line, with no more of it than `width` columns can show.
    fn question_line(&self, block_index: usize, width: usize) -> String {
        let mut line = String::new();
        let text = self
            .blocks
            .get(block_index)
            .map_or("", |block| block.text.as_str());
        for word in text.split_whitespace() {
            if !line.is_empty() {
                line.push(' ');
            }
            line.extend(word.chars().filter(|character| !character.is_control()));
            if display_width(&line) > width {
                break;
            }
        }
        line
    }
}

impl PanelManager {
    pub(crate) fn set_transcript_jump_keys(&mut self, keys: TranscriptJumpKeys) {
        self.transcript_jump_keys = keys;
    }

    /// Paints the overlays, if any, over the panel that was just rendered.
    pub(super) fn render_transcript_overlays(
        &self,
        buffer: &mut RenderBuffer,
        panel: &TextPanel,
        placement: &PanelPlacement,
        theme: &Theme,
    ) {
        let layout = panel.layout(placement.width);
        let position = Point::new(
            TextPanelContentMetrics::new(placement.width).x(placement.x),
            placement.y + text_panel_header_rows(&panel.config),
        );
        let window = panel.transcript_window(&layout, placement.height, placement.width);
        window.render(buffer, position, &self.transcript_jump_keys, theme);
        // Pictures are painted later, so they leave out the rows of the overlays.
        let rows = window.rows_between_overlays(&self.transcript_jump_keys);
        let columns = placement.x..placement.x + placement.width;
        let covered = position.y..position.y + window.rows;
        let shown = position.y + rows.start..position.y + rows.end;
        buffer.pictures.retain(|picture| {
            !columns.contains(&picture.x)
                || !covered.contains(&picture.y)
                || shown.contains(&picture.y)
        });
    }

    /// Whether the focused panel has a transcript to jump in. Lists shown in its place,
    /// such as earlier sessions, do not count.
    pub(crate) fn transcript_focused(&self) -> bool {
        self.focused
            .as_deref()
            .and_then(|id| self.text_panels.get(id))
            .is_some_and(|panel| panel.temporary_context.is_none())
    }

    /// Jumps in the focused panel. Focus, draft and prompt cursor stay as they are.
    pub(crate) fn jump_in_transcript(
        &mut self,
        jump: TranscriptJump,
        terminal_width: usize,
        terminal_height: usize,
    ) -> bool {
        if !self.transcript_focused() {
            return false;
        }
        let Some(placement) = self
            .panel_placements(terminal_width, terminal_height)
            .into_iter()
            .find(|placement| Some(placement.id.as_str()) == self.focused.as_deref())
        else {
            return false;
        };
        if let Some(panel) = self.text_panels.get_mut(&placement.id) {
            panel.jump(jump, placement.height, placement.width);
        }
        true
    }

    /// Handles a mouse press on an overlay. Returns false if there is none at `x`, `y`.
    /// Until the button is released, the text below does not see the pointer either.
    pub(crate) fn press_transcript_overlay(
        &mut self,
        x: usize,
        y: usize,
        terminal_width: usize,
        terminal_height: usize,
    ) -> bool {
        self.transcript_overlay_pressed = self
            .try_press_transcript_overlay(x, y, terminal_width, terminal_height)
            .is_some();
        self.transcript_overlay_pressed
    }

    fn try_press_transcript_overlay(
        &mut self,
        x: usize,
        y: usize,
        terminal_width: usize,
        terminal_height: usize,
    ) -> Option<()> {
        let placement = self.panel_at_position(x, y, terminal_width, terminal_height)?;
        let panel = self.text_panels.get_mut(&placement.id)?;
        let metrics = TextPanelContentMetrics::new(placement.width);
        let screen_row = y.checked_sub(placement.y + text_panel_header_rows(&panel.config))?;
        if !metrics.contains_x(placement.x, x) {
            return None;
        }
        let layout = panel.layout(placement.width);
        let press = panel
            .transcript_window(&layout, placement.height, placement.width)
            .jump_at(
                screen_row,
                metrics.column(placement.x, x),
                &self.transcript_jump_keys,
            )?;
        match press {
            OverlayPress::Answer(answer) => {
                panel.cancel_transcript_search();
                panel.show_answer(&layout, answer, placement.height, placement.width);
            }
            OverlayPress::Latest => {
                panel.jump(TranscriptJump::Latest, placement.height, placement.width);
            }
        }
        Some(())
    }

    pub(crate) fn transcript_overlay_pressed(&self) -> bool {
        self.transcript_overlay_pressed
    }

    pub(crate) fn release_transcript_overlay(&mut self) -> bool {
        std::mem::take(&mut self.transcript_overlay_pressed)
    }
}
