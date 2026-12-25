//! A ribbon on a spring. It overshoots, so quick changes of direction draw
//! loops, and it carries its speed from one move into the next.
use super::{print::*, CursorSettings, Jump};
use eframe::egui::*;
use std::collections::VecDeque;

// Fixed steps give the same ribbon at every refresh rate.
const STEP: f64 = 1. / 240.;
const PULL: f32 = 21.;
const DAMPING: f32 = 0.5;
/// Seconds for the pull to swing around to a new target.
const TURN: f64 = 0.26;

struct Point {
    at: Pos2,
    born: f64,
    /// Distance along the ribbon, for the twist.
    along: f32,
}

pub(super) struct Silk {
    at: Pos2,
    velocity: Vec2,
    target: Pos2,
    /// Where the pull came from when the target last changed, and when.
    origin: Pos2,
    pulled: f64,
    clock: f64,
    points: VecDeque<Point>,
    along: f32,
    side: f32,
    cell: Vec2,
    color: Color32,
}

impl Silk {
    pub fn new(jump: &Jump) -> Self {
        Self {
            at: jump.from,
            velocity: Vec2::ZERO,
            target: jump.from,
            origin: jump.from,
            pulled: jump.now,
            clock: jump.now,
            points: VecDeque::new(),
            along: 0.,
            side: 1.,
            cell: jump.cell,
            color: jump.color,
        }
    }

    pub fn pull(&mut self, jump: &Jump, life: f64) {
        self.advance(jump.now, life);
        self.origin = self.goal(jump.now);
        self.target = jump.to;
        self.pulled = jump.now;
        self.cell = jump.cell;
        self.color = jump.color;
        // Swing to alternate sides. A straight pull would hide the ribbon.
        self.side = -self.side;
    }

    /// Lead the ribbon around a bow. A target that jumps would leave a kink.
    fn goal(&self, now: f64) -> Pos2 {
        let t = ((now - self.pulled) / TURN).clamp(0., 1.) as f32;
        let path = self.target - self.origin;
        let bow = (path.length() * 0.3).min(self.cell.y * 4.) * (t * std::f32::consts::PI).sin();
        self.origin + path * step(0., 0.75, t) + direction(path).rot90() * bow * self.side
    }

    fn advance(&mut self, now: f64, life: f64) {
        // After a pause nothing from before it can still be visible.
        if now - self.clock > life + 1. {
            self.at = self.target;
            self.velocity = Vec2::ZERO;
            self.points.clear();
            self.clock = now;
        }
        while self.clock + STEP <= now {
            let dt = STEP as f32;
            let force = (self.goal(self.clock) - self.at) * PULL * PULL
                - self.velocity * 2. * DAMPING * PULL;
            self.velocity += force * dt;
            let next = self.at + self.velocity * dt;
            self.along += next.distance(self.at);
            self.at = next;
            self.clock += STEP;
            self.points.push_back(Point {
                at: next,
                born: self.clock,
                along: self.along,
            });
        }
        while self.points.front().is_some_and(|p| now - p.born > life) {
            self.points.pop_front();
        }
    }

    pub fn paint(&mut self, p: &Painter, s: &CursorSettings, now: f64) -> bool {
        let life = s.vfx_particle_lifetime * 0.9;
        self.advance(now, life);
        let alpha = s.vfx_opacity as f32 / 255.;
        let points: Vec<_> = self.points.iter().step_by(2).collect();
        let sections = points.windows(3).map(|near| {
            let [before, point, after] = near else {
                unreachable!()
            };
            let normal = direction(after.at - before.at).rot90();
            let age = ((now - point.born) / life) as f32;
            // Turning over narrows the ribbon and shows its darker back.
            let turn = (point.along / (self.cell.y * 3.1) + self.side).cos();
            let speed = after.at.distance(before.at) / (4. * STEP as f32);
            let body = (speed / (self.cell.y * 9.)).min(1.);
            let nose = step(-0.02, 0.09, age);
            let half = nose
                * self.cell.y
                * 0.36
                * (1. - age).powf(0.8)
                * body
                * (0.18 + 0.82 * turn.abs());
            let shine = if turn > 0. {
                mix(self.color, Color32::WHITE, 0.55 * turn * turn)
            } else {
                mix(self.color, Color32::BLACK, 0.35 * turn * turn)
            };
            let light = alpha * (1. - age * age) * body.sqrt();
            Section {
                at: point.at,
                half: normal * half,
                colors: [mix(self.color, shine, 0.4), shine].map(|c| c.gamma_multiply(light)),
            }
        });
        strip(p, sections);
        now - self.pulled < TURN
            || self.velocity.length() > self.cell.y * 0.5
            || self.at.distance(self.target) > 0.5
            || self
                .points
                .front()
                .zip(self.points.back())
                .is_some_and(|(a, b)| a.along + 1. < b.along)
    }
}
