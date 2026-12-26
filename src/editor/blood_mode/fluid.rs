//! A small particle fluid measured in half-cell pixels.
//!
//! One pixel is one column wide and half a row tall, which is close to square in
//! most terminal fonts. Text is a porous medium: blood falls freely through blank
//! space, piles up on words, and creeps through them.

use std::{f32::consts::TAU, ops::Range};

/// Distance at which particles start to push and pull on each other.
const REACH: f32 = 2.3;
const REST_DENSITY: f32 = 2.2;
const STIFFNESS: f32 = 0.035;
const NEAR_STIFFNESS: f32 = 0.075;
const MAX_PUSH: f32 = 0.45;
const AIR_DRAG: f32 = 0.35;
const TEXT_DRAG: f32 = 9.0;
pub(super) const STEP: f32 = 1.0 / 90.0;

/// Repeatable random numbers, so a spill can be tested frame by frame.
pub(super) struct Dice(u32);

impl Dice {
    pub(super) fn new(seed: u32) -> Self {
        Self(seed.wrapping_mul(2_654_435_761) | 1)
    }

    pub(super) fn unit(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 8) as f32 / 16_777_216.0
    }

    pub(super) fn between(&mut self, low: f32, high: f32) -> f32 {
        low + (high - low) * self.unit()
    }
}

#[derive(Clone, Copy)]
pub(super) struct Bead {
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
    /// Until this time the drop flies in front of the page and text cannot stop it.
    pub lands_at: f32,
    pub dies_at: f32,
    /// Radius of the soft disk this drop adds to the painted surface.
    pub size: f32,
    pub rank: f32,
}

/// A soft disk of blood, and the way that it came since the last picture.
#[derive(Clone, Copy)]
pub struct Drop {
    pub x: f32,
    pub y: f32,
    pub path: (f32, f32),
    /// From 0 for blood that lies or creeps to 1 for a drop that flies.
    pub fast: f32,
    pub radius: f32,
    pub strength: f32,
    /// From 0 to 1, and the same for the whole life of a drop.
    pub(super) rank: f32,
}

pub(super) struct Fluid {
    pub width: usize,
    /// Pixels above the status line. The floor is the last of them.
    pub floor: usize,
    pub gravity: f32,
    pub beads: Vec<Bead>,
    /// Drops of a small wound that are not out yet.
    waiting: Vec<Bead>,
    dice: Dice,
    heads: Vec<u32>,
    order: Vec<u32>,
    near: Vec<(u32, f32, f32, f32)>,
}

/// Spreads values that are close together evenly from 0 to 1.
pub(super) fn rank(value: f32) -> f32 {
    (value * 997.0).fract()
}

impl Fluid {
    pub(super) fn new(width: usize, floor: usize) -> Self {
        Self {
            width,
            floor,
            // Every screen takes about the same time to fall through.
            gravity: 1.5 * floor.max(16) as f32,
            beads: Vec::new(),
            waiting: Vec::new(),
            dice: Dice::new(0xb100d),
            heads: Vec::new(),
            order: Vec::new(),
            near: Vec::new(),
        }
    }

    /// Throws `count` drops out of `(x, y)`. Some follow the jet and fall back around
    /// the wound, and the rest are aimed so that they land all over the page.
    pub(super) fn erupt(&mut self, x: f32, y: f32, count: usize, now: f32, end: f32) {
        let floor = self.floor as f32;
        let up = (2.0 * self.gravity * (y * 0.95 + 5.0)).sqrt();
        for _ in 0..count {
            let jet = self.dice.unit() < 0.4;
            let angle = self.dice.unit() * TAU;
            let spread = self.dice.unit().sqrt() * 1.4;
            let vy = -up * self.dice.between(if jet { 0.75 } else { 0.35 }, 1.0);
            let rise = -vy / self.gravity;
            let apex = y + vy * rise * 0.5;
            let land_y = self.dice.between(apex.max(0.0), floor);
            let flight = rise + (2.0 * (land_y - apex).max(0.0) / self.gravity).sqrt();
            let vx = if jet {
                self.dice.between(-1.0, 1.0) * self.width as f32 * 0.07
            } else {
                (self.dice.between(-0.02, 1.02) * self.width as f32 - x) / flight.max(0.25)
            };
            let dies_at = end - self.dice.unit().powf(1.3) * 1.7;
            let size = 1.55 + 0.95 * self.dice.unit().powi(3);
            // The jet falls back into a few columns. They would flicker if as many of its
            // drops were shown as of those that spread over the page.
            let rank = (rank(flight) * if jet { 3.0 } else { 1.0 }).min(1.0);
            self.beads.push(Bead {
                x: x + angle.cos() * spread,
                y: y + angle.sin() * spread,
                vx,
                vy,
                lands_at: now + flight,
                dies_at,
                size,
                rank,
            });
        }
    }

    pub(super) fn len(&self) -> usize {
        self.beads.len() + self.waiting.len()
    }

    /// Lets one drop out at `opens_at`. It runs down the page for `life` seconds.
    pub(super) fn seep(&mut self, x: f32, y: f32, speed: (f32, f32), opens_at: f32, life: f32) {
        self.waiting.push(Bead {
            x,
            y,
            vx: speed.0,
            vy: speed.1,
            lands_at: opens_at,
            dies_at: opens_at + life,
            size: self.dice.between(1.0, 1.6),
            rank: 0.0,
        });
    }

    /// Whether something flies at this speed, from 0 to 1.
    pub(super) fn fast(&self, x: f32, y: f32) -> f32 {
        let slow = 0.36 * self.floor as f32;
        smooth(slow, slow * 2.5, (x * x + y * y).sqrt())
    }

    /// With `tails`, a drop in the air has two smaller ones behind it, so sprays look
    /// like threads and not like dust.
    pub(super) fn drops(&self, now: f32, elapsed: f32, tails: bool, mut put: impl FnMut(Drop)) {
        for bead in &self.beads {
            // The last moments shrink a drop instead of removing it at once.
            let left = ((bead.dies_at - now) * 4.0).clamp(0.3, 1.0);
            let drop = Drop {
                x: bead.x,
                y: bead.y,
                path: (bead.vx * elapsed, bead.vy * elapsed),
                fast: self.fast(bead.vx, bead.vy),
                radius: bead.size * left,
                strength: 0.62,
                rank: bead.rank,
            };
            put(drop);
            if tails && now < bead.lands_at {
                for (behind, thin) in [(0.012, 0.85), (0.026, 0.65)] {
                    put(Drop {
                        x: bead.x - bead.vx * behind,
                        y: bead.y - bead.vy * behind,
                        radius: bead.size * thin,
                        strength: 0.5,
                        ..drop
                    });
                }
            }
        }
    }

    pub(super) fn step(&mut self, now: f32, solid: impl Fn(usize, usize) -> bool) {
        let (width, floor) = (self.width as f32, self.floor as f32);
        self.beads.retain(|bead| now < bead.dies_at);
        let open = |bead: &mut Bead| now >= bead.lands_at;
        self.beads.extend(self.waiting.extract_if(.., open));
        for bead in &mut self.beads {
            let flying = now < bead.lands_at;
            let inside =
                !flying && bead.y >= 0.0 && solid(bead.x.max(0.0) as usize, bead.y as usize / 2);
            let drag = if inside { TEXT_DRAG } else { AIR_DRAG };
            let keep = (-drag * STEP).exp();
            bead.vx *= keep;
            bead.vy = (bead.vy + self.gravity * STEP) * keep;
        }
        // Positions move first, neighbors correct them, and the real displacement
        // becomes the new velocity.
        let before: Vec<(f32, f32)> = self.beads.iter().map(|d| (d.x, d.y)).collect();
        for bead in &mut self.beads {
            bead.x += bead.vx * STEP;
            bead.y += bead.vy * STEP;
        }
        self.relax(now);
        for (bead, (x, y)) in self.beads.iter_mut().zip(before) {
            let jitter = self.dice.unit() * 0.02;
            bead.x = bead.x.clamp(jitter, width - 0.01 - jitter);
            bead.y = bead.y.min(floor - 0.01 - jitter);
            bead.vx = (bead.x - x) / STEP;
            bead.vy = (bead.y - y) / STEP;
        }
    }

    /// Double density relaxation (Clavet, Beaudoin and Poulin, 2005). Far neighbors
    /// pull, which gives surface tension, and close ones push.
    fn relax(&mut self, now: f32) {
        let columns = (self.width as f32 / REACH) as usize + 1;
        let rows = (self.floor as f32 / REACH) as usize + 1;
        let bucket = |bead: &Bead| {
            let column = ((bead.x.max(0.0) / REACH) as usize).min(columns - 1);
            let row = ((bead.y.max(0.0) / REACH) as usize).min(rows - 1);
            row * columns + column
        };
        self.heads.clear();
        self.heads.resize(columns * rows + 1, 0);
        for bead in &self.beads {
            self.heads[bucket(bead) + 1] += 1;
        }
        for index in 1..self.heads.len() {
            self.heads[index] += self.heads[index - 1];
        }
        let mut next = self.heads.clone();
        self.order.clear();
        self.order.resize(self.beads.len(), 0);
        for (index, bead) in self.beads.iter().enumerate() {
            let slot = &mut next[bucket(bead)];
            self.order[*slot as usize] = index as u32;
            *slot += 1;
        }

        for index in 0..self.beads.len() {
            let me = self.beads[index];
            if now < me.lands_at {
                continue;
            }
            let home = bucket(&me);
            let (column, row) = (home % columns, home / columns);
            let (mut density, mut close) = (0.0, 0.0);
            self.near.clear();
            for r in row.saturating_sub(1)..=(row + 1).min(rows - 1) {
                let first = self.heads[r * columns + column.saturating_sub(1)] as usize;
                let last = self.heads[r * columns + (column + 1).min(columns - 1) + 1] as usize;
                for &other in &self.order[first..last] {
                    let you = &self.beads[other as usize];
                    if other as usize == index || now < you.lands_at {
                        continue;
                    }
                    let (dx, dy) = (you.x - me.x, you.y - me.y);
                    let squared = dx * dx + dy * dy;
                    if squared >= REACH * REACH {
                        continue;
                    }
                    let distance = squared.sqrt().max(0.001);
                    let q = 1.0 - distance / REACH;
                    density += q * q;
                    close += q * q * q;
                    self.near.push((other, q, dx / distance, dy / distance));
                }
            }
            let pressure = STIFFNESS * (density - REST_DENSITY);
            let near_pressure = NEAR_STIFFNESS * close;
            let (mut moved_x, mut moved_y) = (0.0, 0.0);
            for &(other, q, dx, dy) in &self.near {
                let push = (pressure * q + near_pressure * q * q).clamp(-MAX_PUSH, MAX_PUSH) * 0.5;
                let you = &mut self.beads[other as usize];
                you.x += dx * push;
                you.y += dy * push;
                moved_x -= dx * push;
                moved_y -= dy * push;
            }
            let me = &mut self.beads[index];
            me.x += moved_x.clamp(-1.0, 1.0);
            me.y += moved_y.clamp(-1.0, 1.0);
        }
    }
}

/// How a wet place dries in the calm look. A drop that runs on leaves a trail, so many
/// drops in a row are one change on the screen and not a flicker. Revide does the same
/// for each pixel.
#[derive(Clone, Copy)]
pub struct Drying {
    /// Seconds that a place stays as wet as it was.
    pub hold: f32,
    /// How much blood dries in a second after that.
    pub rate: f32,
}

impl Drying {
    /// Joins a stream of drops into one surface.
    pub(super) const SLOW: Self = Self {
        hold: 0.5,
        rate: 1.8,
    };
    /// Gives a single drop a short tail.
    pub(super) const QUICK: Self = Self {
        hold: 0.1,
        rate: 3.0,
    };
    /// More blood than this looks the same, and would take too long to dry.
    pub const FULL: f32 = 2.0;
    /// Seconds in which slow blood rises and sinks in Revide. A wave that comes back
    /// soon finds the surface still up.
    pub const RISE: f32 = 0.08;
    pub const FALL: f32 = 0.5;
    /// Around slow blood this low nothing is painted, so words don't need to be on top.
    pub const GONE: f32 = 0.13;
    /// Seconds that the light takes to follow the surface.
    const CALM: f32 = 0.25;

    /// After this time nothing is left of the last drop.
    pub(super) const fn time(self) -> f32 {
        self.hold + Self::FULL / self.rate
    }

    /// The share of the way that something does in `elapsed` seconds if it follows
    /// something else in `time` seconds.
    pub(super) fn follow(elapsed: f32, time: f32) -> f32 {
        1.0 - (-elapsed / time).exp()
    }
}

#[derive(Clone, Copy, Default)]
struct Sample {
    /// The drops that are here now.
    amount: f32,
    /// The part of `amount` that does not fly.
    slowly: f32,
    /// The drops that are or were here.
    film: f32,
    /// Seconds since the film was that thick.
    age: f32,
    relief: f32,
    slow: f32,
}

/// How much blood covers each quarter of a cell. Overlapping drops join into one
/// surface. Positions are in pixels, and every pixel has two samples side by side.
pub struct Field {
    width: usize,
    height: usize,
    samples: Vec<Sample>,
    /// Where blood is or was, as the first and last sample in each direction.
    wet: Option<(usize, usize, usize, usize)>,
}

impl Field {
    pub fn new(columns: usize, rows: usize) -> Self {
        let (width, height) = (columns * 2, rows * 2);
        Self {
            width,
            height,
            samples: vec![Sample::default(); width * height],
            wet: None,
        }
    }

    /// The columns and rows of the cells that can have blood in them.
    pub(super) fn wet(&self) -> (Range<usize>, Range<usize>) {
        self.wet.map_or((0..0, 0..0), |(left, top, right, bottom)| {
            (left / 2..right.div_ceil(2), top / 2..bottom.div_ceil(2))
        })
    }

    pub(super) fn splat(&mut self, drop: Drop) {
        let Drop { x, y, path, .. } = drop;
        let radius = drop.radius;
        let left = ((x.min(x - path.0) - radius) * 2.0).floor().max(0.0) as usize;
        let top = (y.min(y - path.1) - radius).floor().max(0.0) as usize;
        let right = ((x.max(x - path.0) + radius) * 2.0).ceil().max(0.0) as usize;
        let bottom = (y.max(y - path.1) + radius).ceil().max(0.0) as usize;
        let (right, bottom) = (right.min(self.width), bottom.min(self.height));
        if left >= right || top >= bottom {
            return;
        }
        let (l, t, r, b) = self.wet.unwrap_or((left, top, right, bottom));
        self.wet = Some((l.min(left), t.min(top), r.max(right), b.max(bottom)));
        let length = (path.0 * path.0 + path.1 * path.1).max(1e-6);
        for sy in top..bottom {
            for sx in left..right {
                let dx = (sx as f32 + 0.5) / 2.0 - x;
                let dy = sy as f32 + 0.5 - y;
                // The closest point on the way.
                let back = (-(dx * path.0 + dy * path.1) / length).clamp(0.0, 1.0);
                let (dx, dy) = (dx + path.0 * back, dy + path.1 * back);
                let falloff = 1.0 - (dx * dx + dy * dy) / (radius * radius);
                if falloff > 0.0 {
                    let amount = drop.strength * falloff * falloff;
                    let sample = &mut self.samples[sy * self.width + sx];
                    sample.amount += amount;
                    sample.slowly += amount * (1.0 - drop.fast);
                }
            }
        }
    }

    /// Lets the drops since the last call wet the page, and dries what is older. Without
    /// `drying`, only the drops that are here now count. Returns whether everything is dry.
    pub(super) fn settle(&mut self, elapsed: f32, drying: Option<Drying>) -> bool {
        let Some((left, top, right, bottom)) = self.wet else {
            return true;
        };
        let follow = |time| Drying::follow(elapsed, time);
        let (light, rise, fall) = (
            follow(Drying::CALM),
            follow(Drying::RISE),
            follow(Drying::FALL),
        );
        let mut dry = true;
        for row in top..bottom {
            for sample in &mut self.samples[row * self.width + left..row * self.width + right] {
                let amount = std::mem::take(&mut sample.amount);
                let slowly = std::mem::take(&mut sample.slowly);
                let Some(drying) = drying else {
                    (sample.film, sample.relief, sample.slow) = (amount, amount, slowly);
                    dry &= amount <= 0.0;
                    continue;
                };
                let amount = amount.min(Drying::FULL);
                sample.age += elapsed;
                if amount >= sample.film {
                    sample.film = amount;
                    sample.age = 0.0;
                } else if sample.age > drying.hold {
                    sample.film = (sample.film - drying.rate * elapsed).max(amount);
                }
                sample.relief += (sample.film - sample.relief) * light;
                let slowly = slowly.min(Drying::FULL);
                let share = if slowly > sample.slow { rise } else { fall };
                sample.slow += (slowly - sample.slow) * share;
                dry &= sample.film <= 0.0 && sample.slow <= Drying::GONE;
            }
        }
        if dry {
            self.samples.fill(Sample::default());
            self.wet = None;
        }
        dry
    }

    fn sample(&self, x: isize, y: isize) -> &Sample {
        let x = x.clamp(0, self.width as isize - 1) as usize;
        let y = y.clamp(0, self.height as isize - 1) as usize;
        &self.samples[y * self.width + x]
    }

    pub fn at(&self, x: isize, y: isize) -> f32 {
        self.sample(x, y).film
    }

    /// The surface of the slow blood in Revide's calm look. It sinks later than `at`.
    pub fn slow(&self, x: isize, y: isize) -> f32 {
        self.sample(x, y).slow
    }

    /// The surface that the light falls on. It follows `at` slowly.
    pub(super) fn relief(&self, x: isize, y: isize) -> f32 {
        self.sample(x, y).relief
    }
}

pub(super) fn smooth(low: f32, high: f32, value: f32) -> f32 {
    let t = ((value - low) / (high - low)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
