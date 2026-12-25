//! Letters part around the cursor's path and spring back, like water behind
//! a boat. Each frame starts from the resting text, so nothing can drift.
use super::{page::Page, print::*, CursorSettings, Jump};
use crate::grid::Letter;
use eframe::egui::*;

pub(super) struct Wake {
    jump: Jump,
    force: f32,
    side: f32,
}

impl Wake {
    /// Typing leaves the text alone.
    pub fn new(jump: Jump, side: f32) -> Option<Self> {
        let rows = jump.rows();
        (rows > 0.95 && (jump.to - jump.from).abs().max_elem() > 2.01 * jump.cell.x).then(|| Self {
            jump,
            force: (rows / 5.).clamp(0.2, 1.),
            side,
        })
    }

    fn crossing(&self) -> f32 {
        self.jump.duration as f32 * 1.4
    }

    pub fn live(&self, s: &CursorSettings, now: f64) -> bool {
        now - self.jump.now < f64::from(self.crossing()) + 1.9 * s.vfx_particle_lifetime
    }

    /// Rows close enough to the path to move.
    fn reach(&self) -> Rect {
        Rect::from_two_pos(self.jump.from, self.jump.to).expand(self.jump.cell.y * 7.)
    }

    fn offset(&self, at: Pos2, s: &CursorSettings, now: f64) -> Vec2 {
        let Jump { from, to, cell, .. } = self.jump;
        let path = to - from;
        let u = ((at - from).dot(path) / path.length_sq()).clamp(0., 1.);
        let t = (now - self.jump.now) as f32 - u * self.crossing();
        if t <= 0. {
            return Vec2::ZERO;
        }
        // Stretch the ripple with the lifetime setting. End it at rest.
        let t = t * 0.5 / s.vfx_particle_lifetime as f32;
        let settle = (1. - t / 0.95).max(0.);
        let swell = (1. - (-t / 0.03).exp()) * (-3.4 * t).exp() * (11. * t).cos() * settle;
        let away = (at - (from + path * u)) / (cell.y * 2.1);
        let push = away * (0.5 - 0.5 * away.length_sq()).exp();
        // A letter right on the path has no side to go to. Lift it instead.
        let lift = direction(path).rot90() * self.side * (-9. * away.length_sq()).exp() * 0.8;
        (push + lift) * cell.y * 1.3 * self.force * swell
    }
}

/// Neighboring wakes add up, as they would on water.
pub(super) fn paint(wakes: &[Wake], p: &Painter, s: &CursorSettings, page: &Page, now: f64) {
    let Some(reach) = wakes.iter().map(Wake::reach).reduce(Rect::union) else {
        return;
    };
    let grid = page.grid;
    let top = usize::from(grid.coords(reach.min.max(grid.rect.min)).1);
    let bottom = usize::from(grid.coords(reach.max.max(grid.rect.min)).1) + 1;
    let resting = wakes.last().map(|wake| wake.jump.to);
    let mut moved = Vec::new();
    page.letters(top..bottom, |cell, glyph, style, fill| {
        let at = cell.center();
        // The cursor draws the letter underneath it.
        if !reach.contains(at) || resting.is_some_and(|to| cell.contains(to)) {
            return;
        }
        let offset = wakes
            .iter()
            .fold(Vec2::ZERO, |sum, wake| sum + wake.offset(at, s, now));
        if offset.length_sq() > 0.04 {
            moved.push((cell, offset, glyph, style, fill));
        }
    });
    let p = p.with_clip_rect(page.air().intersect(p.clip_rect()));
    // Cover every resting letter first. A moved one may cross its neighbor.
    cover(&p, moved.iter().map(|(cell, _, _, _, fill)| (*cell, *fill)));
    grid.paint_letters(
        &p,
        moved.iter().map(|(cell, offset, glyph, style, _)| {
            Letter::new(cell.translate(*offset), glyph, style)
        }),
    );
}
