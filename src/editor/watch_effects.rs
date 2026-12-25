//! Small effects for commands the agent runs, in the preview and in terminal windows.
//!
//! All of them are functions of the clock and of what happened. They never delay output
//! or move text.

use super::render_buffer::RenderBuffer;
use crate::{
    color::Color,
    theme::{Style, Theme},
};
use std::{
    ops::Range,
    time::{Duration, Instant},
};

pub(super) const STEP: Duration = Duration::from_millis(55);
/// Steps in every effect, as in the edit preview.
pub(super) const STEPS: u8 = 10;
const TYPING: Duration = Duration::from_millis(400);

pub(super) const GREEN: (u8, u8, u8) = (54, 192, 127);
pub(super) const RED: (u8, u8, u8) = (212, 82, 80);
/// How strongly a failure is tinted.
pub(super) const FAILURE: u8 = 44;

pub(super) fn step(since: Duration) -> u8 {
    (since.as_millis() / STEP.as_millis()).min(u128::from(STEPS)) as u8
}

/// Characters of a command typed so far. It types itself while it is already running,
/// never to delay it.
pub(super) fn typed(length: usize, since: Instant, now: Instant) -> usize {
    let spent = now.saturating_duration_since(since).min(TYPING);
    length * spent.as_millis() as usize / TYPING.as_millis() as usize
}

/// Row of a marker on its way to `target`, and of the dot behind it.
pub(super) fn glide(from: usize, target: usize, age: u8) -> (usize, Option<usize>) {
    if age >= 8 || from == target {
        return (target, None);
    }
    // Ease out: most of the way goes by at the start.
    let left = usize::from(8 - age);
    let distance = from.abs_diff(target) * left * left / 64;
    let (row, behind) = if from < target {
        (target - distance, (target - distance).checked_sub(1))
    } else {
        (target + distance, Some(target + distance + 1))
    };
    (row, behind.filter(|_| distance > 0))
}

/// Rows of output that just arrived and still stand out.
#[derive(Default)]
pub(super) struct Ink(Vec<(Range<usize>, Instant)>);

impl Ink {
    /// Marks the rows written since the cursor was on row `before`. A screen has `height`.
    pub fn wet(
        &mut self,
        before: usize,
        (row, column): (usize, usize),
        height: usize,
        now: Instant,
    ) {
        self.dry(now);
        let new = before..row + usize::from(column > 0);
        let recent: usize = self.0.iter().map(|(rows, _)| rows.len()).sum();
        if recent + new.len() > height {
            // A flood has no fresh lines, only motion.
            self.clear();
        } else if !new.is_empty() {
            self.0.push((new, now));
        }
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn dry(&mut self, now: Instant) {
        self.0.retain(|(_, at)| fresh(now, *at) > 0);
    }

    /// Steps left for the freshest output.
    pub fn strength(&self, now: Instant) -> u8 {
        let steps = self.0.iter().map(|(_, at)| fresh(now, *at));
        steps.max().unwrap_or(0)
    }

    /// Each fresh row and how strongly to tint it.
    pub fn rows(&self, now: Instant) -> impl Iterator<Item = (usize, u8)> + '_ {
        self.0.iter().flat_map(move |(rows, at)| {
            let strength = fresh(now, *at) * 5;
            rows.clone().map(move |row| (row, strength))
        })
    }
}

/// Steps left before output that arrived at `at` stops standing out.
fn fresh(now: Instant, at: Instant) -> u8 {
    STEPS - step(now.saturating_duration_since(at))
}

pub(super) fn tint(
    buffer: &mut RenderBuffer,
    columns: Range<usize>,
    row: usize,
    (r, g, b): (u8, u8, u8),
    a: u8,
    theme: &Theme,
) {
    for column in columns {
        buffer.set_bg(column, row, &Color::Rgba { r, g, b, a }, theme);
    }
}

/// Sparks that drift apart over free columns, for a failure that turned into a pass.
pub(super) fn sparks(
    buffer: &mut RenderBuffer,
    free: Range<usize>,
    row: usize,
    party: u8,
    style: &Style,
) {
    let party = usize::from(party);
    for spark in 0..6 {
        let column = free.start + 2 + spark * 5 + party * (spark + 1) / 4;
        let glyph = ["·", "✧", "✦", "✧", "·"][(party + spark) % 5];
        if column < free.end {
            buffer.set_text(column, row, glyph, style);
        }
    }
}

/// Lines worth pointing at in the output of a failed command.
pub(super) fn is_error_line(line: &str) -> bool {
    let line = line.trim_start().to_lowercase();
    [
        "error:",
        "error[",
        "fatal:",
        "panic:",
        "traceback (most recent",
        "--- fail",
        "fail:",
        "fail ",
        "failed ",
        "failed:",
        "assertionerror",
        "npm err",
        "✗",
        "✘",
        "✕",
        "×",
    ]
    .iter()
    .any(|start| line.starts_with(start))
        || [" panicked at ", ": error:", ": error ", ": fatal error"]
            .iter()
            .any(|part| line.contains(part))
        || line.trim_end().ends_with("... failed")
}
