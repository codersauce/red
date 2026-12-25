//! Deleted text falls apart. Undo, or pasting it back, plays the same fall
//! in reverse. Only the two published screens are compared, so the effect
//! never delays an edit and never reads the document.
use super::{page::Page, print::*, CursorSettings};
use crate::grid::Letter;
use eframe::egui::*;
use red::{editor::native::Viewport, theme::Style, unicode_utils::display_width};
use std::{collections::VecDeque, ops::Range};
use unicode_segmentation::UnicodeSegmentation;

/// Deleting a whole screen still has to fit in one frame.
const MOST: usize = 900;
const REMEMBERED: usize = 16;

struct Shard {
    home: Rect,
    glyph: String,
    style: Style,
    fill: Color32,
    velocity: Vec2,
    spin: f32,
    life: f32,
}

struct Burst {
    shards: Vec<Shard>,
    born: f64,
    returning: bool,
    /// The settings sample still shows the text that it pretends to delete.
    cover: bool,
}

#[derive(Default)]
pub(super) struct Shatter {
    bursts: Vec<Burst>,
    deleted: VecDeque<String>,
    view: Option<Viewport>,
}

/// One display column per entry. The rest of a wide glyph is empty.
fn columns<'a>(page: &Page<'a>, row: usize) -> Vec<&'a str> {
    let Some(Some(line)) = page.lines.get(row) else {
        return vec![];
    };
    let mut cells = Vec::new();
    for glyph in line.text.graphemes(true) {
        cells.push(glyph);
        cells.extend(std::iter::repeat_n("", display_width(glyph).max(1) - 1));
    }
    cells.truncate(page.cols.end);
    let mut cells = cells.split_off(page.cols.start.min(cells.len()));
    while cells.last().is_some_and(|cell| *cell == " ") {
        cells.pop();
    }
    cells
}

/// The part of `old` that was cut out to leave `new`, if a single cut does.
fn cut<'a>(old: &[&'a str], new: &[&'a str]) -> Option<Range<usize>> {
    let missing = old.len().checked_sub(new.len()).filter(|n| *n > 0)?;
    let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let tail = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (start + tail >= new.len()).then_some(start..start + missing)
}

/// Find one deletion that explains every changed row. Formatting, popups and
/// unrelated edits match nothing, and nothing is drawn for them.
fn removed(old: &[Vec<&str>], new: &[Vec<&str>]) -> Option<Vec<(usize, Range<usize>)>> {
    let rows = old.len();
    let first = old.iter().zip(new).position(|(a, b)| a != b)?;
    if new.len() != rows {
        return None;
    }
    for gone in 0..rows - first {
        if gone > 0 && new[first..rows - gone] == old[first + gone..] {
            return Some(
                (first..first + gone)
                    .map(|r| (r, 0..old[r].len()))
                    .collect(),
            );
        }
        // At least one row must line up again, unless only one row changed.
        let after = first + 1 + gone;
        if (after < rows || gone == 0) && new[first + 1..rows - gone] == old[after..] {
            let joined = old[first..after].concat();
            let Some(cut) = cut(&joined, &new[first]) else {
                continue;
            };
            let mut start = 0;
            return Some(
                (first..after)
                    .filter_map(|row| {
                        let end = start + old[row].len();
                        let part = cut.start.max(start)..cut.end.min(end);
                        let part = (!part.is_empty()).then(|| part.start - start..part.end - start);
                        start = end;
                        Some((row, part?))
                    })
                    .collect(),
            );
        }
    }
    None
}

fn text(rows: &[Vec<&str>], parts: &[(usize, Range<usize>)]) -> String {
    let lines: Vec<_> = parts
        .iter()
        .map(|(row, cols)| rows[*row][cols.clone()].concat())
        .collect();
    lines.join("\n").trim().to_owned()
}

fn same_place(a: Option<&Viewport>, b: Option<&Viewport>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            (a.window, a.buffer, a.origin, a.size, a.gutter)
                == (b.window, b.buffer, b.origin, b.size, b.gutter)
                && a.anchors.first() == b.anchors.first()
        }
        (None, None) => true,
        _ => false,
    }
}

impl Shatter {
    pub fn clear(&mut self) {
        self.bursts.clear();
    }

    pub fn edited(&mut self, before: &Page, after: &Page, dice: &mut Dice, now: f64) {
        // Returning letters belong to cells that this edit may have changed.
        self.bursts.retain(|burst| !burst.returning);
        if !same_place(before.view, after.view) {
            self.bursts.clear();
            return;
        }
        self.view = after.view.cloned();
        let old: Vec<_> = before.rows.clone().map(|r| columns(before, r)).collect();
        let new: Vec<_> = after.rows.clone().map(|r| columns(after, r)).collect();
        if let Some(parts) = removed(&old, &new) {
            let gone = text(&old, &parts);
            if !gone.is_empty() {
                self.burst(before, &parts, false, false, dice, now);
                self.deleted.retain(|text| *text != gone);
                self.deleted.push_front(gone);
                self.deleted.truncate(REMEMBERED);
            }
        } else if let Some(parts) = removed(&new, &old) {
            if self.deleted.contains(&text(&new, &parts)) {
                self.burst(after, &parts, true, true, dice, now);
            }
        }
    }

    /// Show one row fall and return, without an edit.
    pub fn rehearse(&mut self, page: &Page, row: usize, returning: bool, now: f64) {
        self.bursts.clear();
        self.view = None;
        let parts = [(row, 0..columns(page, page.rows.start + row).len())];
        self.burst(page, &parts, returning, true, &mut Dice::default(), now);
    }

    fn burst(
        &mut self,
        page: &Page,
        parts: &[(usize, Range<usize>)],
        returning: bool,
        cover: bool,
        dice: &mut Dice,
        now: f64,
    ) {
        let cell = page.grid.cell;
        let Some((row, cols)) = parts.first() else {
            return;
        };
        let origin = page
            .grid
            .pos(page.cols.start + cols.start, page.rows.start + row)
            + vec2(-2. * cell.x, cell.y);
        let mut shards = Vec::new();
        for (row, cols) in parts {
            let row = page.rows.start + row;
            let left = page.grid.pos(page.cols.start + cols.start, row).x - 0.5;
            let right = page.grid.pos(page.cols.start + cols.end, row).x + 0.5;
            page.letters(row..row + 1, |home, glyph, style, fill| {
                if shards.len() == MOST || home.left() < left || home.right() > right {
                    return;
                }
                // The blow comes from the cursor's end of the text. Close
                // letters fly up, and distant ones are mostly shaken loose.
                let far = (home.center() - origin).length() / cell.y;
                let kick = 1. / (1. + 0.12 * far);
                shards.push(Shard {
                    home,
                    glyph: glyph.to_owned(),
                    style: style.clone(),
                    fill,
                    velocity: vec2(
                        2. + 7. * kick * dice.roll() + 2.5 * dice.swing(),
                        -(2. + 11. * kick * dice.roll()),
                    ) * cell.y,
                    spin: 9. * dice.swing(),
                    life: 0.7 + 0.3 * dice.roll(),
                });
            });
        }
        if !shards.is_empty() {
            self.bursts.push(Burst {
                shards,
                born: now,
                returning,
                cover,
            });
        }
    }

    pub fn paint(&mut self, p: &Painter, s: &CursorSettings, page: &Page, now: f64) -> bool {
        // Letters in the air are placed on the screen, not in the document.
        if !self.bursts.is_empty() && !same_place(self.view.as_ref(), page.view) {
            self.bursts.clear();
        }
        let life = 1.7 * s.vfx_particle_lifetime as f32;
        let time = |burst: &Burst| {
            let speed = if burst.returning { 1.4 } else { 1. };
            (now - burst.born) as f32 * speed / life
        };
        self.bursts.retain(|burst| time(burst) < 1.);
        let p = p.with_clip_rect(page.air().intersect(p.clip_rect()));
        let gravity = vec2(0., 46. * page.grid.cell.y);
        for burst in &self.bursts {
            let t = time(burst);
            if burst.cover {
                cover(
                    &p,
                    burst.shards.iter().map(|shard| (shard.home, shard.fill)),
                );
            }
            page.grid.paint_letters(
                &p,
                burst.shards.iter().filter_map(|shard| {
                    let u = if burst.returning {
                        // Slow into place instead of arriving at full speed.
                        shard.life * (1. - t.min(0.96) / 0.96).powf(1.6)
                    } else {
                        t
                    };
                    let fade = 1. - step(0.55, 1., u / shard.life);
                    if fade <= 0. {
                        return None;
                    }
                    let t = u * life;
                    let fall = shard.velocity * t + gravity * (0.5 * t * t);
                    Some(Letter {
                        bounds: shard.home.translate(fall),
                        glyph: &shard.glyph,
                        style: &shard.style,
                        opacity: fade,
                        angle: shard.spin * t,
                    })
                }),
            );
        }
        !self.bursts.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(text: &[&'static str]) -> Vec<Vec<&'static str>> {
        text.iter()
            .map(|row| row.trim_end().graphemes(true).collect())
            .collect()
    }

    fn deleted(old: &[&'static str], new: &[&'static str]) -> Option<String> {
        let old = rows(old);
        removed(&old, &rows(new))
            .map(|parts| text(&old, &parts))
            .filter(|gone| !gone.is_empty())
    }

    #[test]
    fn one_cut_explains_deletions_and_nothing_else() {
        let page = ["one", "  two(x)", "three", "four", ""];
        let gone = |new| deleted(&page, new);
        // A line, two lines, the last line and part of a line.
        assert_eq!(gone(&["one", "three", "four", "", ""]).unwrap(), "two(x)");
        assert_eq!(gone(&["one", "four", "", "", ""]).unwrap(), "two(x)\nthree");
        assert_eq!(gone(&["one", "  two(x)", "three", "", ""]).unwrap(), "four");
        assert_eq!(gone(&["one", "  two()", "three", "four", ""]).unwrap(), "x");
        // From the middle of one line to the middle of another.
        assert_eq!(
            gone(&["one", "  twree", "four", "", ""]).unwrap(),
            "o(x)\nth"
        );
        // Scrolled-in text below does not hide the cut.
        assert_eq!(
            gone(&["one", "three", "four", "", "six"]).unwrap(),
            "two(x)"
        );
        // Typing, joining, replacing and reformatting remove no letters.
        assert_eq!(gone(&["one!", "  two(x)", "three", "four", ""]), None);
        assert_eq!(gone(&["one two(x)", "three", "four", "", ""]), None);
        assert_eq!(gone(&["one", "  2", "three", "four", ""]), None);
        assert_eq!(gone(&["1", "  two(x)", "3", "four", ""]), None);
        assert_eq!(gone(&page), None);
    }
}
