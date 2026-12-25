//! A long jump leaves through one ring and arrives through another. The far
//! ring opens at once, so the eye reaches the destination before the cursor.
use super::{print::*, CursorSettings, Jump};
use eframe::egui::{ecolor::Hsva, epaint::EllipseShape, *};
use std::f32::consts::TAU;

/// Shorter jumps are easy to follow. They keep the ordinary trail.
const ROWS: f32 = 4.;

pub(super) struct Portal {
    jump: Jump,
    colors: [Color32; 2],
    sparks: Vec<(Vec2, f32)>,
}

impl Portal {
    pub fn new(jump: Jump, dice: &mut Dice) -> Option<Self> {
        if jump.rows() < ROWS {
            return None;
        }
        let hsva = Hsva::from(jump.color);
        // A gray cursor has no opposite hue. Use a fixed pair instead.
        let colors = if hsva.s < 0.25 {
            [
                Color32::from_rgb(64, 156, 255),
                Color32::from_rgb(255, 150, 50),
            ]
        } else {
            let other = Hsva {
                h: (hsva.h + 0.5).fract(),
                s: hsva.s.max(0.6),
                v: hsva.v.max(0.8),
                a: 1.,
            };
            [jump.color, other.into()]
        };
        let sparks = (0..14)
            .map(|_| {
                let v = vec2(dice.swing() * 9., 5. + 15. * dice.roll()) * jump.cell.y;
                (v, 0.5 + 0.5 * dice.roll())
            })
            .collect();
        Some(Self {
            jump,
            colors,
            sparks,
        })
    }

    /// Down unless the jump goes up, including along a single line.
    fn way(&self) -> f32 {
        if self.jump.to.y < self.jump.from.y - 0.5 {
            -1.
        } else {
            1.
        }
    }

    fn progress(&self, s: &CursorSettings, now: f64) -> f32 {
        ((now - self.jump.now) / (0.84 * s.vfx_particle_lifetime)) as f32
    }

    fn mouths(&self) -> [Pos2; 2] {
        let lip = vec2(0., self.way() * self.jump.cell.y * 0.5);
        [self.jump.from + lip, self.jump.to - lip]
    }

    pub fn paint(&self, p: &Painter, s: &CursorSettings, now: f64) -> bool {
        let t = self.progress(s, now);
        if t >= 1. {
            return false;
        }
        let alpha = s.vfx_opacity as f32 / 255.;
        let [enter, leave] = self.mouths();
        let open = [
            step(0., 0.14, t) * (1. - step(0.36, 0.56, t)),
            step(0.04, 0.24, t) * (1. - step(0.68, 1., t)),
        ];
        for ((at, open), (color, spin)) in [enter, leave]
            .into_iter()
            .zip(open)
            .zip(self.colors.into_iter().zip([-1., 1.]))
        {
            self.ring(p, at, open, color.gamma_multiply(alpha), spin * t * 9.);
        }
        let flight = (t - 0.4) * 0.84 * s.vfx_particle_lifetime as f32;
        if flight > 0. {
            for (velocity, life) in &self.sparks {
                let fade = 1. - (t - 0.4) / (0.6 * life);
                if fade > 0. {
                    let velocity = vec2(velocity.x, velocity.y * self.way());
                    let at = leave + velocity * ((1. - (-6. * flight).exp()) / 6.);
                    p.line_segment(
                        [at, at - velocity * 0.018 * fade],
                        (
                            self.jump.cell.x * 0.14,
                            self.colors[1].gamma_multiply(alpha * fade),
                        ),
                    );
                }
            }
        }
        true
    }

    fn ring(&self, p: &Painter, at: Pos2, open: f32, color: Color32, spin: f32) {
        if open < 0.02 {
            return;
        }
        let h = self.jump.cell.y;
        let radius = vec2(h * 1.25, h * 0.34) * open;
        p.add(EllipseShape::filled(
            at,
            radius,
            Color32::from_black_alpha((190. * open) as u8),
        ));
        for (width, light) in [(0.42, 0.10), (0.24, 0.24), (0.09, 1.)] {
            p.add(EllipseShape::stroke(
                at,
                radius,
                Stroke::new(h * width, color.gamma_multiply(light * open)),
            ));
        }
        // Light circling inside the rim gives the flat ellipse some depth.
        for i in 0..9 {
            let depth = 0.45 + 0.4 * (i % 3) as f32 / 2.;
            let start = spin / depth + i as f32 * TAU / 9.;
            let arc = (0..=6)
                .map(|n| at + Vec2::angled(start + n as f32 * 0.09) * radius * depth)
                .collect();
            p.add(Shape::line(
                arc,
                Stroke::new(h * 0.05, color.gamma_multiply(0.75 * open)),
            ));
        }
    }

    /// Draw the cursor sinking or emerging. False once it has arrived.
    pub fn fly(&self, p: &Painter, s: &CursorSettings, rect: Rect, now: f64) -> bool {
        let t = self.progress(s, now);
        if t >= 0.74 {
            return false;
        }
        let way = self.way();
        let [enter, leave] = self.mouths();
        let h = self.jump.cell.y;
        let (slide, mouth, before) = if t < 0.4 {
            let sink = step(0.08, 0.36, t);
            let from = self.jump.from - self.jump.to;
            (from + vec2(0., way * h * 1.1 * sink * sink), enter, true)
        } else {
            // Overshoot the cell once before settling into it.
            let u = (t - 0.4) / 0.34;
            let rise =
                1. - (1. - u).powi(3) * (1. + 2.4 * u) + 0.22 * (u * std::f32::consts::PI).sin();
            (vec2(0., way * h * 1.1 * (rise - 1.)), leave, false)
        };
        // Only the side of the ring that the cursor is on can be seen.
        let mut clip = p.clip_rect();
        if (way > 0.) == before {
            clip.max.y = clip.max.y.min(mouth.y);
        } else {
            clip.min.y = clip.min.y.max(mouth.y);
        }
        p.with_clip_rect(clip)
            .rect_filled(rect.translate(slide), 0., self.jump.color);
        true
    }
}
