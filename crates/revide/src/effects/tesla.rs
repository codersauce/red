//! Lightning from the old position to the new one, redrawn as it flickers.
use super::{print::*, CursorSettings, Jump};
use eframe::egui::*;

struct Spark {
    velocity: Vec2,
    life: f32,
}

/// One flash: a trunk and its thinner branches.
struct Strike {
    at: f32,
    life: f32,
    lines: Vec<(Vec<Pos2>, f32)>,
}

pub(super) struct Tesla {
    jump: Jump,
    strikes: Vec<Strike>,
    sparks: Vec<Spark>,
}

/// Displace midpoints, halving the sway each time the line is divided.
fn crackle(from: Pos2, to: Pos2, sway: f32, steps: usize, dice: &mut Dice) -> Vec<Pos2> {
    let across = direction(to - from).rot90();
    let mut line = vec![from, to];
    let mut sway = sway;
    for _ in 0..steps {
        let mut next = Vec::with_capacity(line.len() * 2);
        for pair in line.windows(2) {
            next.push(pair[0]);
            next.push(pair[0].lerp(pair[1], 0.5) + across * sway * dice.swing());
        }
        next.push(to);
        line = next;
        sway *= 0.56;
    }
    line
}

impl Tesla {
    /// `calm` holds the bolt steady. Repeated jumps must not strobe.
    pub fn new(jump: Jump, calm: bool, dice: &mut Dice) -> Option<Self> {
        let rows = jump.rows();
        if rows < 0.95 {
            return None;
        }
        let length = jump.from.distance(jump.to);
        let heading = direction(jump.to - jump.from).angle();
        let flashes: &[(f32, f32)] = if calm || rows < 3. {
            &[(0., 0.55)]
        } else {
            &[(0., 0.16), (0.2, 0.16), (0.4, 0.6)]
        };
        let strikes = flashes
            .iter()
            .map(|&(at, life)| {
                let sway = (length * 0.16).min(jump.cell.y * 3.2);
                let steps = (length / jump.cell.x).log2().clamp(2., 6.) as usize;
                let trunk = crackle(jump.from, jump.to, sway, steps, dice);
                let mut lines = Vec::new();
                if rows >= 3. {
                    for _ in 0..4 + (dice.roll() * 3.) as usize {
                        let u = 0.08 + 0.75 * dice.roll();
                        let start = trunk[(u * (trunk.len() - 1) as f32) as usize];
                        let turn = (0.35 + 0.6 * dice.roll()).copysign(dice.swing());
                        let reach = (length * (0.12 + 0.2 * dice.roll())).min(jump.cell.y * 9.);
                        let end = start + Vec2::angled(heading + turn) * reach;
                        lines.push((crackle(start, end, reach * 0.18, 4, dice), 0.45));
                    }
                }
                lines.push((trunk, 1.));
                Strike { at, life, lines }
            })
            .collect();
        let sparks = (0..(rows * 2.).clamp(3., 18.) as usize)
            .map(|_| Spark {
                velocity: Vec2::angled(heading + 2.6 * dice.swing())
                    * jump.cell.y
                    * (5. + 17. * dice.roll()),
                life: 0.45 + 0.55 * dice.roll(),
            })
            .collect();
        Some(Self {
            jump,
            strikes,
            sparks,
        })
    }

    #[cfg(test)]
    pub fn flashes(&self) -> usize {
        self.strikes.len()
    }

    pub fn paint(&self, p: &Painter, s: &CursorSettings, now: f64) -> bool {
        let life = s.vfx_particle_lifetime as f32;
        let age = (now - self.jump.now) as f32;
        let t = age / life;
        if t >= 1. {
            return false;
        }
        let alpha = s.vfx_opacity as f32 / 255.;
        let color = self.jump.color;
        let hot = mix(color, Color32::WHITE, 0.82);
        for strike in &self.strikes {
            let u = (t - strike.at) / strike.life;
            if !(0. ..1.).contains(&u) {
                continue;
            }
            let light = alpha * (1. - u * u);
            for (line, weight) in &strike.lines {
                for (width, tint, share) in
                    [(0.75, color, 0.10), (0.36, color, 0.28), (0.1, hot, 1.)]
                {
                    p.add(Shape::line(
                        line.clone(),
                        Stroke::new(
                            self.jump.cell.y * width * weight,
                            tint.gamma_multiply(share * light * weight.sqrt()),
                        ),
                    ));
                }
            }
        }
        for spark in &self.sparks {
            let fade = 1. - t / spark.life;
            if fade <= 0. {
                continue;
            }
            let gravity = vec2(0., self.jump.cell.y * 38.);
            let at = self.jump.to + spark.velocity * age + gravity * (0.5 * age * age);
            let speed = spark.velocity + gravity * age;
            p.line_segment(
                [at, at - speed * 0.022],
                (self.jump.cell.x * 0.13, hot.gamma_multiply(alpha * fade)),
            );
        }
        true
    }
}
