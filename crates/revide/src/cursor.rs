//! All positions here are logical screen points. Red owns the actual caret.
//! Animation must never shift text input, hit testing or the IME candidate window.
use crate::grid::{rgb, Grid};
use eframe::egui::{self, *};
use red::{
    buffer::BufferId, config::CursorShape, editor::native::Caret, unicode_utils::display_width,
    window::WindowId,
};
use std::time::Duration;

use crate::effects::{self, Body, CursorSettings, Effect, Effects, Jump, Page, Pulse};
use crate::scene::pacing;
use red::editing::Mode;

pub(crate) fn eased(elapsed: f64, duration: f64) -> f32 {
    if duration <= 0. {
        return 1.;
    }
    let t = (elapsed / duration).clamp(0., 1.) as f32;
    1. - (1. - t).powi(3)
}

/// Interpolate each vertex between the fast leading edge and slower back.
/// Projection instead of per-axis easing keeps the shape convex on diagonals.
fn trail(cell: Rect, head: Vec2, tail: Vec2) -> [Pos2; 4] {
    let axis = head - tail;
    let half = cell.size() * 0.5;
    let span = half.dot(axis.abs());
    [
        cell.left_top(),
        cell.right_top(),
        cell.right_bottom(),
        cell.left_bottom(),
    ]
    .map(|corner| {
        let weight = if span > 0. {
            0.5 + 0.5 * (corner - cell.center()).dot(axis) / span
        } else {
            1.
        };
        corner + tail + (head - tail) * weight
    })
}

/// Paint a jump at a given time and return the position of its leading edge.
/// The settings preview can freeze this frame without requesting another one.
pub(crate) fn paint_trail(
    painter: &Painter,
    settings: &CursorSettings,
    rect: Rect,
    offset: Vec2,
    color: Color32,
    elapsed: f64,
    duration: f64,
) -> Rect {
    let tail = offset * (1. - eased(elapsed, duration));
    let head = offset * (1. - eased(elapsed, duration * (1. - settings.trail_size)));
    if head != tail {
        let vertices = trail(rect, head, tail);
        let tint = color.gamma_multiply(0.64);
        if settings.antialiasing {
            painter.add(Shape::convex_polygon(vertices.to_vec(), tint, Stroke::NONE));
        } else {
            let mut mesh = Mesh::default();
            for point in vertices {
                mesh.colored_vertex(point, tint);
            }
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(0, 2, 3);
            painter.add(mesh);
        }
    }
    rect.translate(head)
}

const BLINK: f64 = 0.55;

#[derive(Default)]
pub struct Cursor {
    last: Option<Target>,
    from: Option<Pos2>,
    changed_at: f64,
    settings: CursorSettings,
    effects: Effects,
    duration: f64,
    typing_trail: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct Target {
    at: Pos2,
    shape: CursorShape,
    mode: Mode,
    pane: Option<(WindowId, BufferId)>,
    grid: Rect,
    cell: Vec2,
}

impl Cursor {
    pub fn new(settings: CursorSettings) -> Self {
        Self {
            settings,
            ..Self::default()
        }
    }
    pub fn reset(&mut self) {
        self.effects.clear();
        self.last = None;
        self.from = None;
    }

    /// Only one effect compares screens. Don't keep the old one for the rest.
    pub fn watches_edits(&self) -> bool {
        self.settings.has(Effect::Shatter)
            && self.settings.vfx_opacity > 0.
            && self.settings.vfx_particle_lifetime > 0.
    }

    pub fn edited(&mut self, before: &Page, after: &Page, mode: Mode, now: f64) {
        if self.animates(mode) {
            self.effects.edited(before, after, now);
        }
    }

    fn animates(&self, mode: Mode) -> bool {
        match mode {
            Mode::Insert => self.settings.animate_in_insert_mode,
            Mode::Command | Mode::Search => self.settings.animate_command_line,
            _ => true,
        }
    }

    fn position(&self, target: Pos2, now: f64) -> Pos2 {
        self.from.map_or(target, |from| {
            from.lerp(target, eased(now - self.changed_at, self.duration))
        })
    }

    fn advance(&mut self, target: Target, now: f64, motion: bool) {
        let motion =
            motion && self.animates(target.mode) && self.last.is_none_or(|t| self.animates(t.mode));
        if !motion {
            self.from = None;
            self.effects.clear();
        }
        if self.last == Some(target) {
            return;
        }
        let interrupted = self.from.is_some() && self.last.is_some_and(|t| t.mode == Mode::Insert);
        self.from = self
            .last
            .filter(|old| {
                motion
                    && target.pane.is_some()
                    && old.pane == target.pane
                    && old.at != target.at
                    && old.grid == target.grid
                    && old.cell == target.cell
            })
            .map(|old| self.position(old.at, now));
        // A new mode or a waiting key changes only the shape. Let the effects
        // of the last move finish under it.
        let stays = self.last.is_some_and(|old| {
            Target {
                shape: target.shape,
                mode: target.mode,
                ..old
            } == target
        });
        if self.from.is_none() && !stays {
            self.effects.settle();
        }
        let short = self.from.is_some_and(|from| {
            (target.at.y - from.y).abs() < 0.1
                && (target.at.x - from.x).abs() <= 2.01 * target.cell.x
        });
        // Only slow a shrinking tail when another insert step interrupts it.
        // At full trail size the head is already at the new character.
        self.typing_trail =
            interrupted && short && target.mode == Mode::Insert && self.settings.trail_size == 1.;
        self.duration = if short {
            self.settings
                .short_animation_length
                .min(self.settings.animation_length)
        } else {
            self.settings.animation_length
        };
        self.last = Some(target);
        self.changed_at = now;
    }

    pub fn paint(
        &mut self,
        painter: &Painter,
        grid: &Grid,
        caret: Option<&Caret>,
        preedit: &str,
        page: Option<Page>,
        motion: bool,
    ) {
        let ctx = painter.ctx();
        let (now, focused) = ctx.input(|i| (i.time, i.focused));
        let Some(caret) = caret else {
            self.reset();
            return;
        };
        let (x, y) = caret.position;
        let at = grid.pos(x, y);
        let width = display_width(&caret.text).max(1);
        let cell = Rect::from_min_size(at, grid.cell * vec2(width as f32, 1.));
        let style = if self.settings.cell_color_fallback {
            caret.cell_style.as_ref().unwrap_or(&caret.style)
        } else {
            &caret.style
        };
        let color = self.settings.ink(rgb(style.bg, Color32::LIGHT_GRAY));
        if !focused {
            self.reset();
            let outline = self.settings.unfocused_outline_width as f32 * grid.cell.y;
            if outline > 0.
                && matches!(
                    caret.shape,
                    CursorShape::SteadyBlock | CursorShape::BlinkingBlock | CursorShape::Default
                )
            {
                painter.rect_stroke(cell, 0., (outline, color), StrokeKind::Inside);
            }
            return;
        }
        ctx.output_mut(|o| {
            o.ime = Some(egui::output::IMEOutput {
                rect: grid.rect,
                cursor_rect: cell,
            })
        });
        if !preedit.is_empty() {
            self.reset();
            grid.preedit(painter, at, preedit);
            return;
        }
        let target = Target {
            at,
            shape: caret.shape,
            mode: caret.mode,
            pane: caret.navigation,
            grid: grid.rect,
            cell: grid.cell,
        };
        let previous = self.last;
        self.advance(target, now, motion);
        if previous != Some(target) {
            if let Some(from) = self.from {
                self.effects.jump(
                    &self.settings,
                    Jump {
                        from: from + cell.size() * 0.5,
                        to: cell.center(),
                        cell: grid.cell,
                        color,
                        now,
                        duration: self.duration,
                    },
                );
            }
        }
        let moving =
            page.is_some_and(|page| self.effects.paint_text(painter, &self.settings, &page, now));
        let painted = self
            .effects
            .paint(painter, &self.settings, grid.cell, color, now);
        if moving || painted {
            pacing::animate(ctx);
        }
        let elapsed = (now - self.changed_at).max(0.);
        use CursorShape::*;
        let mut rect = match caret.shape {
            SteadyBar | BlinkingBar => Rect::from_min_size(cell.min, vec2(2., cell.height())),
            SteadyUnderscore | BlinkingUnderscore => {
                Rect::from_min_size(cell.left_bottom() - vec2(0., 2.), vec2(cell.width(), 2.))
            }
            _ => cell,
        };
        let mut shaped = false;
        match self.effects.body(painter, &self.settings, rect, now) {
            Body::Plain => {}
            Body::Arrived => self.from = None,
            Body::Drawn => {
                pacing::animate(ctx);
                return;
            }
            Body::Shaped(shape) => {
                rect = shape;
                shaped = true;
                pacing::animate(ctx);
            }
        }
        if let Some(from) = self.from {
            if shaped {
                self.from = None;
            } else if elapsed < self.duration {
                rect = paint_trail(
                    painter,
                    &self.settings,
                    rect,
                    from - at,
                    color,
                    elapsed,
                    self.duration,
                );
                if self.typing_trail {
                    pacing::typing_trail(ctx, self.duration - elapsed);
                } else {
                    pacing::animate(ctx);
                }
            } else {
                self.from = None;
            }
        }
        let mut beating = false;
        if motion
            && self.animates(caret.mode)
            && self.settings.has(Effect::Blood)
            && self.settings.vfx_opacity > 0.
            && self.settings.vfx_particle_lifetime > 0.
        {
            match effects::pulse(elapsed) {
                Pulse::Waiting(rest) => pacing::after(ctx, Duration::from_secs_f64(rest)),
                Pulse::Beating(open) => {
                    beating = true;
                    pacing::animate(ctx);
                    let halo = rect.expand(grid.cell.x * 0.42 * open);
                    painter.rect_filled(halo, grid.cell.x * 0.2, color.gamma_multiply(0.3));
                    rect = rect.expand(grid.cell.x * 0.14 * open);
                    shaped = true;
                }
                Pulse::Resting => {}
            }
        }
        let mut opacity = 1.;
        // A blink in the middle of a beat would read as a dropped frame.
        if motion
            && !beating
            && matches!(
                caret.shape,
                BlinkingBlock | BlinkingBar | BlinkingUnderscore
            )
        {
            if self.settings.smooth_blink {
                opacity = 0.5 + 0.5 * ((elapsed / BLINK) as f32 * std::f32::consts::PI).cos();
                pacing::animate(ctx);
            } else {
                pacing::after(ctx, Duration::from_secs_f64(BLINK - elapsed % BLINK));
                if elapsed % (2. * BLINK) >= BLINK {
                    return;
                }
            }
        }
        let ink = color.gamma_multiply(opacity);
        painter.rect_filled(rect, 0., ink);
        let block = !matches!(
            caret.shape,
            SteadyBar | BlinkingBar | SteadyUnderscore | BlinkingUnderscore
        );
        if rect == cell || shaped && block {
            let style = if self.settings.has(Effect::Blood) {
                let [r, g, b, _] = effects::CREAM.to_array();
                &red::theme::Style {
                    fg: Some(red::color::Color::Rgb { r, g, b }),
                    ..style.clone()
                }
            } else {
                style
            };
            grid.paint_cursor_glyph(painter, cell, &caret.text, style, opacity);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::Effect;
    use red::buffer::Buffer;

    fn caret() -> Caret {
        Caret {
            position: (1, 2),
            cell_style: None,
            mode: Mode::Normal,
            text: "東".into(),
            style: red::theme::Style::default(),
            shape: CursorShape::Default,
            navigation: Some((WindowId(1), Buffer::new(None, String::new()).id())),
        }
    }

    fn frame(
        cursor: &mut Cursor,
        c: Option<&Caret>,
        time: f64,
        motion: bool,
        effect: Effect,
    ) -> egui::FullOutput {
        cursor.settings.vfx_mode = vec![effect];
        paint(&Context::default(), cursor, c, time, motion)
    }

    fn paint(
        ctx: &Context,
        cursor: &mut Cursor,
        c: Option<&Caret>,
        time: f64,
        motion: bool,
    ) -> egui::FullOutput {
        ctx.begin_pass(RawInput {
            time: Some(time),
            focused: true,
            ..Default::default()
        });
        let grid = Grid::new(ctx, Rect::from_min_size(Pos2::ZERO, vec2(800., 480.)), 16.);
        cursor.paint(
            &ctx.layer_painter(LayerId::background()),
            &grid,
            c,
            "",
            None,
            motion,
        );
        ctx.end_pass()
    }

    fn ring(frame: &egui::FullOutput) -> Option<&egui::epaint::CircleShape> {
        frame.shapes.iter().find_map(|shape| match &shape.shape {
            Shape::Circle(c) => Some(c),
            _ => None,
        })
    }

    #[test]
    fn only_interrupted_short_insert_steps_with_a_stationary_head_use_slower_wakes() {
        let ctx = Context::default();
        let mut cursor = Cursor::default();
        let mut c = caret();
        c.shape = CursorShape::SteadyBar;
        let mut step = |mode, position, trail_size, time| {
            c.mode = mode;
            c.position = position;
            cursor.settings.trail_size = trail_size;
            let out = paint(&ctx, &mut cursor, Some(&c), time, true);
            if mode == Mode::Insert && trail_size == 1. {
                let Shape::Rect(head) = &out.shapes.last().unwrap().shape else {
                    panic!("expected a bar cursor");
                };
                assert_eq!(
                    head.rect.min,
                    out.platform_output.ime.unwrap().cursor_rect.min
                );
            }
            out.viewport_output[&ViewportId::ROOT].repaint_delay
        };

        let frame = Duration::from_secs(1) / 120;
        step(Mode::Normal, (1, 2), 1., 0.);
        assert_eq!(step(Mode::Normal, (2, 2), 1., 1.), frame);
        assert_eq!(step(Mode::Insert, (3, 2), 1., 1.02), frame);
        assert_eq!(step(Mode::Insert, (4, 2), 1., 1.04), frame * 2);
        assert_eq!(step(Mode::Insert, (4, 2), 1., 1.06), frame * 2);
        let remaining = step(Mode::Insert, (4, 2), 1., 1.068);
        assert_eq!(remaining, Duration::from_millis(12));
        assert_eq!(step(Mode::Insert, (4, 2), 1., 1.079), frame);
        assert_eq!(step(Mode::Insert, (4, 2), 1., 1.09), Duration::MAX);
        assert_eq!(step(Mode::Insert, (5, 2), 1., 2.), frame);
        assert_eq!(step(Mode::Insert, (7, 2), 1., 2.04), frame * 2);
        assert_eq!(step(Mode::Insert, (10, 2), 1., 2.06), frame);
        assert_eq!(step(Mode::Insert, (10, 3), 1., 2.08), frame);
        step(Mode::Insert, (10, 3), 1., 3.);
        step(Mode::Insert, (11, 3), 0.5, 4.);
        assert_eq!(step(Mode::Insert, (12, 3), 0.5, 4.02), frame);
    }

    #[test]
    fn ripple_expands_fades_and_stops_without_moving_the_ime_anchor() {
        let mut cursor = Cursor::default();
        let mut c = caret();
        let mut render = |c: &Caret, t| frame(&mut cursor, Some(c), t, true, Effect::Ripple);
        assert!(ring(&render(&c, 0.)).is_none());
        c.position = (8, 4);
        let start = render(&c, 1.);
        let middle = render(&c, 1.12);
        let end = render(&c, 1.26);
        let a = ring(&start).unwrap();
        let b = ring(&middle).unwrap();
        assert_eq!(a.center, b.center);
        assert_eq!(
            a.center,
            start.platform_output.ime.unwrap().cursor_rect.center()
        );
        assert_eq!(
            a.center,
            end.platform_output.ime.unwrap().cursor_rect.center()
        );
        assert!(b.radius > a.radius && b.stroke.color.a() < a.stroke.color.a());
        assert!(ring(&end).is_none());
        assert!(cursor.from.is_none());
    }

    #[test]
    fn pane_switch_typing_hidden_cursor_and_reduced_motion_never_pulse() {
        let mut cursor = Cursor::default();
        let mut c = caret();
        frame(&mut cursor, Some(&c), 0., true, Effect::Ripple);
        c.position = (5, 3);
        c.navigation.as_mut().unwrap().0 = WindowId(2);
        assert!(ring(&frame(&mut cursor, Some(&c), 1., true, Effect::Ripple)).is_none());
        c.position = (9, 3);
        assert!(ring(&frame(&mut cursor, Some(&c), 2., false, Effect::Ripple)).is_none());
        assert!(cursor.from.is_none());
        c.position = (11, 3);
        assert!(ring(&frame(&mut cursor, Some(&c), 3., true, Effect::None)).is_none());
        c.navigation = None;
        c.shape = CursorShape::SteadyBar;
        c.position = (12, 3);
        assert!(ring(&frame(&mut cursor, Some(&c), 4., true, Effect::Ripple)).is_none());
        frame(&mut cursor, None, 5., true, Effect::Ripple);
        assert!(cursor.last.is_none());
    }

    #[test]
    fn interruption_continues_from_the_visible_position() {
        let mut cursor = Cursor::default();
        let c = caret();
        let mut t = Target {
            at: Pos2::ZERO,
            shape: c.shape,
            mode: c.mode,
            pane: c.navigation,
            grid: Rect::EVERYTHING,
            cell: vec2(9., 18.),
        };
        cursor.advance(t, 0., true);
        t.at = pos2(80., 10.);
        cursor.advance(t, 1., true);
        let start = cursor.position(t.at, 1.02);
        assert!(0. < start.x && start.x < 80.);
        t.at = pos2(20., 90.);
        cursor.advance(t, 1.02, true);
        assert_eq!(cursor.from, Some(start));
        t.cell = vec2(10., 21.);
        t.at = pos2(90., 42.);
        cursor.advance(t, 1.03, true);
        assert!(cursor.from.is_none());
    }

    #[test]
    fn a_new_shape_keeps_the_effects_of_the_last_move() {
        let mut cursor = Cursor::default();
        let mut c = caret();
        let mut render = |c: &Caret, t| frame(&mut cursor, Some(c), t, true, Effect::Ripple);
        render(&c, 0.);
        c.position = (20, 9);
        assert!(ring(&render(&c, 1.)).is_some());
        c.shape = CursorShape::SteadyUnderscore;
        assert!(ring(&render(&c, 1.05)).is_some());
        c.mode = Mode::Insert;
        assert!(ring(&render(&c, 1.1)).is_some());
        // Another pane has nothing to do with that move.
        c.navigation = None;
        assert!(ring(&render(&c, 1.12)).is_none());
    }

    #[test]
    fn a_heart_beats_a_few_times_and_then_sleeps() {
        let ctx = Context::default();
        let mut cursor = Cursor::default();
        cursor.settings.vfx_mode = vec![Effect::Blood];
        let mut c = caret();
        c.shape = CursorShape::SteadyBlock;
        let mut cursor_at = |time: f64| {
            let frame = paint(&ctx, &mut cursor, Some(&c), time, true);
            let block = frame.shapes.iter().rev().find_map(|s| match &s.shape {
                Shape::Rect(r) => Some((r.rect.width(), r.fill)),
                _ => None,
            });
            let delay = frame.viewport_output[&ViewportId::ROOT].repaint_delay;
            (block.unwrap(), delay)
        };
        for n in 0..4 {
            cursor_at(f64::from(n) * 0.01);
        }
        let ((rest, color), wait) = cursor_at(0.5);
        assert_eq!(color, Color32::from_rgb(220, 31, 58));
        assert!(wait > Duration::from_millis(300) && wait < Duration::from_secs(1));
        // The first beat follows a second of rest.
        let ((open, _), wait) = cursor_at(1.09);
        assert!(open > rest && wait < Duration::from_millis(50));
        let ((after, _), wait) = cursor_at(8.);
        assert_eq!(after, rest);
        assert_eq!(wait, Duration::MAX);
    }

    #[test]
    fn a_heart_rests_where_animation_is_off() {
        let ctx = Context::default();
        // Whether the cursor grows, or asks for a frame, when a beat is due.
        let beats = |mode, settings: CursorSettings| {
            let mut cursor = Cursor {
                settings,
                ..Default::default()
            };
            cursor.settings.vfx_mode = vec![Effect::Blood];
            let mut c = caret();
            c.shape = CursorShape::SteadyBlock;
            c.mode = mode;
            let mut at = |time| {
                let frame = paint(&ctx, &mut cursor, Some(&c), time, true);
                let width = frame.shapes.iter().rev().find_map(|s| match &s.shape {
                    Shape::Rect(r) => Some(r.rect.width()),
                    _ => None,
                });
                let delay = frame.viewport_output[&ViewportId::ROOT].repaint_delay;
                (width.unwrap(), delay)
            };
            for n in 0..4 {
                at(f64::from(n) * 0.01);
            }
            let (rest, _) = at(0.5);
            let (open, wait) = at(1.09);
            assert_eq!(open > rest, wait < Duration::MAX);
            open > rest
        };
        let on = CursorSettings::default;
        let no_insert = || CursorSettings {
            animate_in_insert_mode: false,
            ..on()
        };
        let no_command = || CursorSettings {
            animate_command_line: false,
            ..on()
        };
        for mode in [Mode::Normal, Mode::Insert, Mode::Command, Mode::Search] {
            assert!(beats(mode, on()), "{mode:?}");
            assert_eq!(beats(mode, no_insert()), mode != Mode::Insert, "{mode:?}");
            let typed = matches!(mode, Mode::Command | Mode::Search);
            assert_eq!(beats(mode, no_command()), !typed, "{mode:?}");
        }
        let still = CursorSettings {
            vfx_particle_lifetime: 0.,
            ..on()
        };
        assert!(!beats(Mode::Normal, still));
    }
}
