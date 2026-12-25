//! Small arrows with a label, drawn over the editor.
//!
//! The caller says which cells a target occupies in the current frame. This module
//! finds a place for the label beside it. A label never covers its target, the
//! layer, or another arrow; if there is no such place, that arrow is not drawn.

use super::{guide::overlap, guide_light::Glow, RenderBuffer, ScreenRect};
use crate::{
    theme::{Style, Theme},
    unicode_utils::{display_width, truncate_display_width},
};

const MAX_LABEL: usize = 32;

/// Where the pointed-at thing is, and what to say about it.
#[derive(Debug, Clone)]
pub(crate) struct Arrow {
    pub target: ScreenRect,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Placed {
    /// Text pieces and their first cell.
    pieces: Vec<(usize, usize, String)>,
    covers: Vec<ScreenRect>,
}

/// Draws the arrows that fit and returns the cells they use.
pub(crate) fn draw(
    buffer: &mut RenderBuffer,
    theme: &Theme,
    arrows: &[Arrow],
    keep_clear: &[ScreenRect],
) -> Vec<ScreenRect> {
    let glow = Glow::new(theme);
    let style = Style {
        fg: Some(glow.surface),
        bg: Some(glow.text()),
        bold: true,
        ..Style::default()
    };
    let mut taken = keep_clear.to_vec();
    // No label may sit on something that another arrow points at, unless that is a
    // whole window, which is too big to keep clear.
    let small: Vec<_> = arrows
        .iter()
        .map(|arrow| arrow.target)
        .filter(|target| target.width.min(target.height) <= 1)
        .collect();
    let mut used = Vec::new();
    for arrow in arrows {
        let blocked: Vec<_> = taken.iter().chain(&small).copied().collect();
        let Some(placed) = place(buffer, arrow, &blocked) else {
            continue;
        };
        for (x, y, text) in &placed.pieces {
            buffer.set_text(*x, *y, text, &style);
        }
        taken.extend(&placed.covers);
        used.extend(&placed.covers);
    }
    used
}

fn place(buffer: &RenderBuffer, arrow: &Arrow, blocked: &[ScreenRect]) -> Option<Placed> {
    let label = format!(" {} ", truncate_display_width(&arrow.label, MAX_LABEL));
    beside(buffer, arrow.target, &label, blocked)
        .or_else(|| inside_blank_space(buffer, arrow.target, &label, blocked))
}

/// The best place outside the target: least text hidden, then closest to its middle.
fn beside(
    buffer: &RenderBuffer,
    target: ScreenRect,
    label: &str,
    blocked: &[ScreenRect],
) -> Option<Placed> {
    let width = display_width(label);
    let mut candidates: Vec<(usize, Placed)> = Vec::new();
    let middle_y = target.y + target.height / 2;
    for y in target.y..target.y + target.height {
        let distance = y.abs_diff(middle_y);
        // `label ─▶` to the left of the target, `◀─ label` to the right.
        if let Some(x) = target.x.checked_sub(width + 2) {
            let pieces = vec![(x, y, format!("{label}─▶"))];
            candidates.push((distance, placed(pieces)));
        }
        let pieces = vec![(target.x + target.width, y, format!("◀─{label}"))];
        candidates.push((distance, placed(pieces)));
    }
    // Something wide can be pointed at anywhere along it.
    let below = target.y + target.height;
    for eighth in [4, 3, 5, 2, 6, 1, 7] {
        let tip = target.x + target.width * eighth / 8;
        let distance = 1 + tip.abs_diff(target.x + target.width / 2);
        let label_x = tip
            .saturating_sub(width / 2)
            .min(buffer.width.saturating_sub(width));
        if let Some(y) = target.y.checked_sub(2) {
            let pieces = vec![
                (label_x, y, label.to_string()),
                (tip, y + 1, "▼".to_string()),
            ];
            candidates.push((distance, placed(pieces)));
        }
        let pieces = vec![
            (tip, below, "▲".to_string()),
            (label_x, below + 1, label.to_string()),
        ];
        candidates.push((distance, placed(pieces)));
    }

    candidates
        .into_iter()
        .filter(|(_, placed)| fits(buffer, placed, blocked))
        .filter(|(_, placed)| {
            placed
                .covers
                .iter()
                .all(|cells| overlap(*cells, target) == 0)
        })
        .min_by_key(|(distance, placed)| (hidden_text(buffer, placed), *distance))
        .map(|(_, placed)| placed)
}

/// A target that fills the screen has no outside. A label in its empty cells hides
/// nothing of it.
fn inside_blank_space(
    buffer: &RenderBuffer,
    target: ScreenRect,
    label: &str,
    blocked: &[ScreenRect],
) -> Option<Placed> {
    let width = display_width(label);
    let x = (target.x + target.width).checked_sub(width + 1)?;
    if x < target.x || target.height < 2 {
        return None;
    }
    (target.y..target.y + target.height)
        .map(|y| placed(vec![(x, y, label.to_string())]))
        .find(|placed| fits(buffer, placed, blocked) && hidden_text(buffer, placed) == 0)
}

fn placed(pieces: Vec<(usize, usize, String)>) -> Placed {
    let covers = pieces
        .iter()
        .map(|(x, y, text)| ScreenRect {
            x: *x,
            y: *y,
            width: display_width(text),
            height: 1,
        })
        .collect();
    Placed { pieces, covers }
}

fn fits(buffer: &RenderBuffer, placed: &Placed, blocked: &[ScreenRect]) -> bool {
    placed.covers.iter().all(|cells| {
        cells.x + cells.width <= buffer.width
            // The last row belongs to messages and prompts.
            && cells.y + 1 < buffer.height
            && blocked.iter().all(|other| overlap(*cells, *other) == 0)
    })
}

fn hidden_text(buffer: &RenderBuffer, placed: &Placed) -> usize {
    placed
        .covers
        .iter()
        .flat_map(|cells| (cells.x..cells.x + cells.width).map(move |x| (x, cells.y)))
        .filter(|(x, y)| {
            buffer
                .cells
                .get(y * buffer.width + x)
                .is_some_and(|cell| !cell.text.trim().is_empty())
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: usize, y: usize, width: usize, height: usize) -> ScreenRect {
        ScreenRect {
            x,
            y,
            width,
            height,
        }
    }

    fn drawn(target: ScreenRect, keep_clear: &[ScreenRect]) -> (RenderBuffer, Vec<ScreenRect>) {
        let mut buffer = RenderBuffer::new(60, 20, &Style::default());
        let arrow = Arrow {
            target,
            label: "drag here".into(),
        };
        let used = draw(&mut buffer, &Theme::default(), &[arrow], keep_clear);
        (buffer, used)
    }

    #[test]
    fn points_from_every_side_without_covering_the_target() {
        for target in [
            rect(30, 0, 1, 18),
            rect(0, 10, 60, 1),
            rect(0, 18, 60, 1),
            rect(0, 0, 20, 18),
            rect(40, 0, 20, 18),
            rect(59, 0, 1, 1),
            rect(0, 0, 1, 1),
        ] {
            let (_, used) = drawn(target, &[]);
            assert!(!used.is_empty(), "nothing points at {target:?}");
            assert!(used.iter().all(|cells| overlap(*cells, target) == 0));
        }
    }

    #[test]
    fn keeps_off_the_layer_and_draws_nothing_when_there_is_no_room() {
        let layer = rect(0, 0, 60, 17);
        assert!(drawn(rect(0, 18, 60, 1), &[layer]).1.is_empty());
    }

    #[test]
    fn a_window_that_fills_the_screen_is_labelled_in_an_empty_place() {
        let (buffer, used) = drawn(rect(0, 0, 60, 20), &[]);
        assert_eq!(used.len(), 1);
        let text: String = buffer.cells.iter().map(|cell| cell.c).collect();
        assert!(text.contains("drag here"));
    }

    #[test]
    fn a_wide_target_is_named_beside_what_covers_its_middle() {
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());
        let target = rect(0, 22, 80, 1);
        let arrows = [Arrow {
            target,
            label: "status line".into(),
        }];
        let layer = rect(30, 14, 50, 8);
        let used = draw(&mut buffer, &Theme::default(), &arrows, &[layer]);
        assert!(!used.is_empty());
        assert!(used
            .iter()
            .all(|cells| overlap(*cells, layer) + overlap(*cells, target) == 0));
    }
}
