//! The look of blood-lang.org: a crimson drop, torn ink edges and ordered
//! dither. The drop flies, splats, drips, then rests with a heartbeat.
use super::{print::*, CursorSettings, Jump};
use eframe::egui::*;
use std::f32::consts::TAU;

pub(super) const CRIMSON: Color32 = Color32::from_rgb(220, 31, 58);
const LIGHT: Color32 = Color32::from_rgb(255, 88, 104);
const DARK: Color32 = Color32::from_rgb(132, 16, 36);
const WINE: Color32 = Color32::from_rgb(61, 6, 16);
/// Text on the crimson block, in every theme.
pub(crate) const CREAM: Color32 = Color32::from_rgb(255, 243, 236);

struct Fleck {
    velocity: Vec2,
    radius: f32,
    life: f32,
}

struct Drip {
    x: f32,
    length: f32,
    delay: f32,
    width: f32,
}

pub(super) struct Blood {
    jump: Jump,
    seed: u32,
    /// How far the jump went, from 0 for a word to 1 for half a screen.
    force: f32,
    flecks: Vec<Fleck>,
    drips: Vec<Drip>,
}

impl Blood {
    /// Typing and single steps stay clean. They only recolor the cursor.
    pub fn new(jump: Jump, dice: &mut Dice) -> Option<Self> {
        let rows = jump.rows();
        if rows < 1.5 {
            return None;
        }
        let force = (rows / 14.).clamp(0.12, 1.);
        let heading = direction(jump.to - jump.from).angle();
        let flecks = (0..(6. + 22. * force) as usize)
            .map(|_| {
                // Most of it carries on forward. A little bounces back.
                let spread = dice.swing() * if dice.roll() < 0.8 { 0.85 } else { 2.8 };
                Fleck {
                    velocity: Vec2::angled(heading + spread)
                        * jump.cell.y
                        * (4. + (10. + 16. * force) * dice.roll()),
                    radius: jump.cell.x * (0.07 + 0.17 * dice.roll().powi(2)),
                    life: 0.5 + 0.9 * dice.roll(),
                }
            })
            .collect();
        let count = if rows < 3. {
            0
        } else {
            1 + (2.99 * force) as usize
        };
        let drips = [0.2, -0.75, 0.95][..count]
            .iter()
            .map(|x| Drip {
                x: (x + 0.15 * dice.swing()) * jump.cell.x,
                length: jump.cell.y * (0.8 + (0.7 + 1.5 * force) * dice.roll()),
                delay: 0.12 * dice.roll(),
                width: jump.cell.x * (0.13 + 0.07 * dice.roll()),
            })
            .collect();
        Some(Self {
            jump,
            seed: (dice.roll() * 1e6) as u32,
            force,
            flecks,
            drips,
        })
    }

    fn progress(&self, now: f64) -> f32 {
        crate::cursor::eased(now - self.jump.now, self.jump.duration)
    }

    /// Everything the drop leaves behind.
    pub fn paint(&self, p: &Painter, s: &CursorSettings, now: f64) -> bool {
        let life = s.vfx_particle_lifetime as f32;
        let alpha = s.vfx_opacity as f32 / 255.;
        let age = (now - self.jump.now) as f32;
        if age >= life * 3.2 + self.jump.duration as f32 {
            return false;
        }
        let landed = age - self.jump.duration as f32;
        if age < life * 1.1 {
            self.streak(p, age / life, self.progress(now), alpha);
        }
        if landed >= 0. {
            self.splat(p, landed / life, alpha);
            self.run(p, landed / life, alpha);
            for fleck in &self.flecks {
                let t = landed / (life * fleck.life);
                if t < 1. {
                    // Air stops a fleck quickly. Then it falls a little.
                    let at = self.jump.to
                        + fleck.velocity * ((1. - (-7. * landed).exp()) / 7.)
                        + vec2(0., self.jump.cell.y * 5. * landed * landed);
                    let tint = mix(CRIMSON, DARK, t).gamma_multiply(alpha * (1. - t * t));
                    p.circle_filled(at, fleck.radius * (1. - 0.4 * t), tint);
                }
            }
        }
        true
    }

    fn streak(&self, p: &Painter, t: f32, head: f32, alpha: f32) {
        let Jump { from, to, cell, .. } = self.jump;
        let axis = direction(to - from);
        let length = from.distance(to);
        let widest = cell.y * (0.4 + 0.3 * self.force);
        let tail = step(0.12, 1.1, t);
        let area = Rect::from_two_pos(from, to).expand(widest);
        let mut dots = Dots::new(p, cell, length * widest * 2.);
        let span = |y: f32| {
            if axis.y.abs() < 0.02 {
                return area.x_range();
            }
            let center = from.x + (y - from.y) * axis.x / axis.y;
            let half = widest / axis.y.abs();
            Rangef::new(center - half, center + half)
        };
        dots.fill(area.intersect(p.clip_rect()), span, |at| {
            let along = (at - from).dot(axis);
            let u = along / length;
            if u < tail || u > head {
                return (0., CRIMSON);
            }
            let across = (at - from).dot(axis.rot90());
            // Two scales of noise tear the edges, one side at a time.
            let side = self.seed ^ u32::from(across > 0.);
            let torn = 0.55
                + 0.45 * noise(side, along / (cell.y * 0.7))
                + 0.25 * noise(side ^ 77, along / (cell.y * 0.17));
            let half = widest * (0.22 + 0.78 * u * u) * torn;
            let edge = across.abs() / half;
            if edge >= 1. {
                return (0., CRIMSON);
            }
            let dry = ((u - tail) / (1. - tail).max(0.05)).clamp(0., 1.);
            let coverage = (1. - edge).powf(0.45) * (0.25 + 0.95 * dry) * (1.15 - 0.75 * t);
            let tint = if across < -0.35 * half {
                LIGHT
            } else if across > 0.45 * half {
                DARK
            } else {
                CRIMSON
            };
            (coverage, tint.gamma_multiply(alpha))
        });
        dots.paint(p);
    }

    fn splat(&self, p: &Painter, t: f32, alpha: f32) {
        if t >= 1. {
            return;
        }
        let Jump { to, cell, .. } = self.jump;
        let reach = cell.y * (0.65 + 1.05 * self.force) * (1. - (-14. * t).exp());
        let area = Rect::from_center_size(to, Vec2::splat(reach * 2.8));
        let mut dots = Dots::new(p, cell, area.area());
        dots.fill(
            area.intersect(p.clip_rect()),
            |_| Rangef::EVERYTHING,
            |at| {
                let v = at - to;
                let turn = (v.angle() / TAU + 0.5) * 11.;
                // Blend the last arm into the first so the outline closes.
                let arm = lerp(
                    noise(self.seed, turn)..=noise(self.seed, turn - 11.),
                    step(9.5, 11., turn),
                );
                let edge = v.length() / (reach * (0.5 + 0.9 * arm * arm));
                let coverage = (1. - edge * edge) * 1.25 * (1. - t).powf(0.8);
                let tint = if v.x + v.y < -0.35 * reach {
                    LIGHT
                } else if v.x + v.y > 0.4 * reach {
                    DARK
                } else {
                    CRIMSON
                };
                (coverage, tint.gamma_multiply(alpha))
            },
        );
        dots.paint(p);
    }

    fn run(&self, p: &Painter, t: f32, alpha: f32) {
        let Jump { to, cell, .. } = self.jump;
        for drip in &self.drips {
            let t = (t - drip.delay) / 3.;
            if t <= 0. || t >= 1. {
                continue;
            }
            let top = pos2(to.x + drip.x, to.y + cell.y * 0.45);
            let bottom = top + vec2(0., drip.length * (1. - (-5. * t).exp()));
            let tint = mix(CRIMSON, WINE, step(0.15, 0.85, t))
                .gamma_multiply((alpha * 1.1).min(1.) * (1. - step(0.7, 1., t)));
            // Draw the thread and its bead as one shape. Two would overlap.
            let bead = drip.width * 1.35;
            let end = bottom.y + bead;
            strip(
                p,
                (0..=28).map(|i| {
                    // Crowd the sections into the round end.
                    let u = 1. - (1. - i as f32 / 28.).powi(2);
                    let y = lerp(top.y..=end, u);
                    let thread = drip.width * lerp(0.8..=0.5, u);
                    let round = (bead * bead - (y - bottom.y).powi(2)).max(0.).sqrt();
                    let half = if y < bottom.y {
                        thread.max(round)
                    } else {
                        round
                    };
                    Section {
                        at: pos2(top.x, y),
                        half: vec2(half.max(0.01), 0.),
                        colors: [tint; 2],
                    }
                }),
            );
        }
    }

    /// The cursor as a drop with its point trailing, until it lands.
    pub fn fly(&self, p: &Painter, now: f64) -> bool {
        let t = self.progress(now);
        if t >= 1. {
            return false;
        }
        let Jump { from, to, cell, .. } = self.jump;
        let at = from.lerp(to, t);
        let axis = direction(to - from);
        let radius = cell.x * 0.72;
        let tip = -axis * radius * (1.7 + 3. * (1. - t));
        // The cone touches the bulb where its sides are tangent to it.
        let open = (radius / tip.length()).acos();
        let back = tip.angle();
        let mut outline = vec![at + tip];
        outline.extend((0..=24).map(|i| {
            let a = back + open + (TAU - 2. * open) * i as f32 / 24.;
            at + Vec2::angled(a) * radius
        }));
        p.add(Shape::convex_polygon(outline, CRIMSON, Stroke::NONE));
        p.circle_filled(at - vec2(0.28, 0.3) * radius, radius * 0.2, LIGHT);
        true
    }

    /// The block squashes on impact and springs back to its cell.
    pub fn land(&self, rect: Rect, now: f64) -> Option<Rect> {
        let t = (now - self.jump.now - self.jump.duration) as f32;
        let bounce = (0.3 + 0.2 * self.force) * (-11. * t).exp() * (26. * t).cos();
        (t < 0.4).then(|| {
            let size = rect.size() * vec2(1. + bounce, 1. - 0.6 * bounce);
            Rect::from_min_size(rect.center_bottom() - vec2(size.x * 0.5, size.y), size)
        })
    }
}

const REST: f64 = 1.;
const BEAT: f64 = 60. / 96.;
const BEATS: f64 = 4.;

pub(crate) enum Pulse {
    /// Seconds until the first beat.
    Waiting(f64),
    /// How far the heart is open, from 0 to 1.
    Beating(f32),
    Resting,
}

/// A few beats once the cursor rests. Then nothing needs another frame.
pub(crate) fn pulse(rested: f64) -> Pulse {
    let t = rested - REST;
    if t < 0. {
        return Pulse::Waiting(-t);
    }
    if t >= BEATS * BEAT {
        return Pulse::Resting;
    }
    let t = (t % BEAT) as f32;
    let thump = |at: f32, width: f32| (-((t - at) / width).powi(2)).exp();
    Pulse::Beating(thump(0.09, 0.045) + 0.65 * thump(0.27, 0.05))
}
