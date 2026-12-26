//! What bleeds while blood mode is on: deleted text, errors and saved files.
//!
//! Each moment only starts a drawing. None of them changes text, waits for an edit
//! or holds one up.

use std::time::{Duration, Instant};

use unicode_segmentation::UnicodeSegmentation;

use super::{
    flow::{Bleeding, Blood, Moment, Pane, MAX_LETTERS},
    Motion,
};
use crate::{
    buffer::BufferId,
    editing::Mode,
    editor::Editor,
    lsp::DiagnosticSeverity,
    ui::ScreenRect,
    undo::{TextPosition, TextRange},
    unicode_utils::trim_line_ending,
};

/// Language servers take reports back and send them again while they check a file.
const SETTLED: Duration = Duration::from_millis(500);
/// A broken build is one disaster, not a hundred.
const MAX_ERRORS: usize = 5;
/// A macro can delete many times before a window hears of it.
const MAX_PASSED_ON: usize = 16;

/// A terminal that takes this long for a frame would hold up the next key.
const SLOW_FRAME: Duration = Duration::from_millis(50);
const REST: Duration = Duration::from_secs(10);

/// The errors that the user has seen in the current buffer.
#[derive(Default)]
pub(super) struct Watch {
    remote: bool,
    slow_frames: usize,
    rests_until: Option<Instant>,
    errors: Option<(BufferId, Vec<Known>)>,
    pub(super) changed: Option<Instant>,
}

impl Watch {
    /// A connection takes more frames than it can show at once. Nothing here notices
    /// that until the user waits for a letter, so moments stay on this machine.
    pub(super) fn new(remote: bool) -> Self {
        Self {
            remote,
            ..Self::default()
        }
    }

    fn is_quiet(&self, now: Instant) -> bool {
        self.remote || self.rests_until.is_some_and(|until| now < until)
    }

    /// Whether the terminal is fast enough to go on. A single slow frame is no problem,
    /// and a busy computer gets a pause instead of an end.
    pub(super) fn keeps_up(&mut self, frame: Duration, now: Instant) -> bool {
        self.slow_frames = if frame > SLOW_FRAME {
            self.slow_frames + 1
        } else {
            0
        };
        if self.slow_frames >= 3 {
            self.slow_frames = 0;
            self.rests_until = Some(now + REST);
        }
        !self.is_quiet(now)
    }
}

#[derive(Clone)]
struct Known {
    message: String,
    /// Follows the text for as long as the error is reported.
    at: TextPosition,
}

/// Errors that are only in `now`, and those that are only in `before`.
fn news(before: &[Known], now: &[Known]) -> (Vec<TextPosition>, Vec<TextPosition>) {
    let mut gone: Vec<_> = before.iter().collect();
    let mut new = Vec::new();
    for error in now {
        // The same message can be there more than once.
        match gone.iter().position(|old| old.message == error.message) {
            Some(index) => drop(gone.remove(index)),
            None => new.push(error.at),
        }
    }
    (new, gone.iter().map(|error| error.at).collect())
}

fn pane(area: ScreenRect) -> Pane {
    (area.x, area.y, area.width, area.height)
}

impl Editor {
    fn moments_bleed(&self) -> bool {
        self.wears_blood()
            && !self.blood.watch.is_quiet(Instant::now())
            && (self.terminal_output_enabled || self.native_window)
            && !self.config.agent.reduced_motion
            && self.current_dialog.is_none()
            && !self.workspace_manager.is_active()
            && self.window_manager.active_window().is_some()
    }

    /// The active window without its bars.
    pub(super) fn moment_area(&self) -> ScreenRect {
        let window = self.window();
        ScreenRect {
            x: self.window_to_terminal_x(window, 0),
            y: self.window_to_terminal_y(window, 0),
            width: window.inner_width(),
            height: self.window_vheight(window),
        }
    }

    /// Where a window may show moments now, as a column, a row, a width and a height.
    pub(in crate::editor) fn bleeds_in(&self) -> Option<Pane> {
        self.moments_bleed().then(|| pane(self.moment_area()))
    }

    /// A spill covers everything. Moments end when their window moves or is covered.
    pub(super) fn shows_moments(&self, motion: &Motion) -> bool {
        motion
            .area
            .is_none_or(|area| self.moments_bleed() && area == self.moment_area())
    }

    fn bleed(&mut self, moment: Moment) {
        let now = Instant::now();
        let area = self.moment_area();
        if self.native_window {
            if self.blood.passed_on.len() < MAX_PASSED_ON {
                self.blood.passed_on.push(Bleeding::Moment {
                    moment,
                    pane: pane(area),
                });
            }
            return;
        }
        let running = self
            .blood
            .motion
            .as_ref()
            .is_some_and(|motion| !motion.blood.is_over(now) && self.shows_moments(motion));
        if !running {
            let Some(page) = self.previous_render_buffer.clone() else {
                return;
            };
            let floor = (area.y + area.height).min(page.height);
            let blood = Blood::moments(page.width, page.height, floor, now);
            let mut motion = Motion::new(self.in_look(blood), page, self.theme.style.clone());
            motion.area = Some(area);
            self.blood.motion = Some(Box::new(motion));
        }
        if let Some(motion) = &mut self.blood.motion {
            // A spill is already the bigger event.
            if motion.blood.takes_moments() {
                motion.blood.add(moment, now);
            }
        }
    }

    /// Call this before `range` is replaced, while its letters still have a place.
    pub(in crate::editor) fn bleed_cut(&mut self, range: TextRange, new_text: &str) {
        // Replaced text did not go away, and a corrected typo is not worth a drop.
        let one_letter =
            range.start.line == range.end.line && range.end.character <= range.start.character + 1;
        if !self.wears_blood()
            || !new_text.trim().is_empty()
            || (one_letter && self.mode == Mode::Insert)
            || !self.moments_bleed()
            // A macro can edit thousands of times before the next frame.
            || self.last_rendered_viewport != self.rendered_viewport()
        {
            return;
        }
        let letters = self.letters_in(range);
        if !letters.is_empty() {
            self.bleed(Moment::Cut(letters));
        }
    }

    fn letters_in(&self, range: TextRange) -> Vec<(usize, usize, String)> {
        let window = self.window();
        let layout = self.layout_for_window(window);
        let buffer = self.current_buffer();
        let tabs = self.tab_stops_for_buffer_index(window.buffer_index);
        let model = self.config.editing_model;
        let mut letters = Vec::new();
        let mut last = None;
        for line in layout.rows.iter().map(|row| row.line) {
            // A wrapped line has several rows.
            if last.replace(line) == Some(line) || line < range.start.line || line > range.end.line
            {
                continue;
            }
            let Some(text) = buffer.get(line) else {
                continue;
            };
            let first = if line == range.start.line {
                range.start.character
            } else {
                0
            };
            let end = if line == range.end.line {
                range.end.character
            } else {
                usize::MAX
            };
            let (mut character, mut column) = (0, 0);
            for glyph in trim_line_ending(&text).graphemes(true) {
                if character >= end {
                    break;
                }
                let inside = character >= first;
                character += glyph.chars().count();
                let start = column;
                column += model.source_cell_width(glyph, column, tabs);
                if !inside || glyph.trim().is_empty() || column != start + 1 {
                    continue;
                }
                let place = self.display_col_range_points_in_layout(
                    window,
                    &layout,
                    line,
                    start,
                    start + 1,
                );
                if let Some(point) = place.first() {
                    letters.push((point.x, point.y, glyph.to_owned()));
                    if letters.len() == MAX_LETTERS {
                        return letters;
                    }
                }
            }
        }
        letters
    }

    pub(in crate::editor) fn bleed_saved(&mut self) {
        if !self.moments_bleed() {
            return;
        }
        if let Some((x, y)) = self.render_cursor_position() {
            self.bleed(Moment::Saved(x, y));
        }
    }

    pub(in crate::editor) fn blood_errors_changed(&mut self) {
        self.blood.watch.changed = Some(Instant::now());
    }

    pub(super) fn watch_errors(&mut self) {
        if !self.moments_bleed() {
            return;
        }
        let id = self.current_buffer().id();
        let watch = &self.blood.watch;
        let first_look = watch.errors.as_ref().is_none_or(|(seen, _)| *seen != id);
        let settled = watch.changed.is_some_and(|at| at.elapsed() >= SETTLED);
        // Half a word is always an error. Nothing bleeds while the user types.
        if !first_look && (!settled || self.mode == Mode::Insert) {
            return;
        }
        let now = self.current_errors();
        self.blood.watch.changed = None;
        let before = self.blood.watch.errors.replace((id, now.clone()));
        let Some((_, before)) = before.filter(|_| !first_look) else {
            return;
        };
        let (new, gone) = news(&before, &now);
        for (places, moment) in [
            (new, Moment::Error as fn(usize, usize) -> Moment),
            (gone, Moment::Fixed),
        ] {
            let cells: Vec<_> = places.iter().filter_map(|at| self.cell_of(*at)).collect();
            for (x, y) in cells.into_iter().take(MAX_ERRORS) {
                self.bleed(moment(x, y));
            }
        }
    }

    fn current_errors(&self) -> Vec<Known> {
        let buffer = self.current_buffer();
        let Some(diagnostics) = buffer
            .uri()
            .ok()
            .flatten()
            .and_then(|uri| self.diagnostics.get(&uri))
        else {
            return Vec::new();
        };
        diagnostics
            .iter()
            .filter(|diagnostic| matches!(diagnostic.severity, Some(DiagnosticSeverity::Error)))
            .map(|diagnostic| {
                let start = &diagnostic.range.start;
                let line = buffer.get(start.line).unwrap_or_default();
                let mut units = 0;
                let character = line
                    .chars()
                    .take_while(|c| {
                        units += c.len_utf16();
                        units <= start.character
                    })
                    .count();
                Known {
                    message: diagnostic.message.clone(),
                    at: TextPosition::new(start.line, character),
                }
            })
            .collect()
    }

    fn cell_of(&self, at: TextPosition) -> Option<(usize, usize)> {
        let window = self.window();
        let text = self.current_buffer().get(at.line)?;
        let before: String = trim_line_ending(&text).chars().take(at.character).collect();
        let tabs = self.tab_stops_for_buffer_index(window.buffer_index);
        let column = self.config.editing_model.source_width(&before, tabs);
        let layout = self.layout_for_window(window);
        let point = *self
            .display_col_range_points_in_layout(window, &layout, at.line, column, column + 1)
            .first()?;
        Some((point.x, point.y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known(errors: &[(&str, usize)]) -> Vec<Known> {
        errors
            .iter()
            .map(|(message, line)| Known {
                message: (*message).into(),
                at: TextPosition::new(*line, 0),
            })
            .collect()
    }

    #[test]
    fn a_slow_terminal_gets_a_pause_and_a_remote_one_gets_nothing() {
        let (fast, slow) = (Duration::from_millis(2), Duration::from_millis(90));
        let now = Instant::now();
        let mut watch = Watch::new(false);
        assert!([slow, slow, fast, slow, slow]
            .into_iter()
            .all(|frame| watch.keeps_up(frame, now)));
        assert!(!watch.keeps_up(slow, now));
        assert!(watch.is_quiet(now + REST / 2));
        assert!(!watch.is_quiet(now + REST));
        assert!(Watch::new(true).is_quiet(now));
    }

    #[test]
    fn an_error_that_moved_is_not_a_new_one() {
        let lines = |before: &[_], now: &[_]| {
            let (new, gone) = news(&known(before), &known(now));
            let lines = |places: Vec<TextPosition>| -> Vec<_> {
                places.iter().map(|place| place.line).collect()
            };
            (lines(new), lines(gone))
        };
        assert_eq!(lines(&[("a", 1)], &[("a", 9)]), (vec![], vec![]));
        assert_eq!(lines(&[("a", 1)], &[("b", 2)]), (vec![2], vec![1]));
        // The same message twice is two errors.
        assert_eq!(lines(&[("a", 1)], &[("a", 1), ("a", 5)]).0, vec![5]);
        assert_eq!(lines(&[("a", 1), ("a", 5)], &[("a", 1)]).1, vec![5]);
    }
}
