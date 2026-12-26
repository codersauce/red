//! How blood moves, without any drawing. The terminal paints it with characters,
//! and Revide paints the same drops on the graphics card.
//!
//! Positions are in pixels: one column wide and half a row tall.

use std::time::{Duration, Instant};

use super::fluid::{rank, smooth, Dice, Drop, Drying, Field, Fluid, STEP};

/// A slow screen gets slower blood instead of large jumps, but only for so long.
const MAX_STEPS_PER_FRAME: usize = 6;
pub(super) const GIVE_UP: Duration = Duration::from_secs(9);

/// The cursor beats twice, then bursts.
const BURST: f32 = 0.62;
const POUR_END: f32 = 1.7;
const SOAK_ALL: f32 = 2.7;
const SPILL_END: f32 = 4.6;
const RETURN_END: f32 = 1.9;

/// Deleting a whole page still has to look like one wound.
pub const MAX_LETTERS: usize = 240;
const MAX_WOUND: usize = 420;
/// Holding `dd` adds to the same puddle instead of slowing the editor down.
const MAX_DROPS: usize = 900;
/// In the calm look, drops leave trails, so few of them cover a lot, and the text in a
/// small window has to stay the main thing.
const CALM_DROPS: std::ops::RangeInclusive<usize> = 60..=200;
const CELLS_PER_DROP: usize = 12;

/// Something in the editor that bleeds. Places are cells on the screen.
#[derive(Clone, Debug, PartialEq)]
pub enum Moment {
    /// Text was deleted. Each letter comes with the cell that it stood in.
    Cut(Vec<(usize, usize, String)>),
    Error(usize, usize),
    Fixed(usize, usize),
    Saved(usize, usize),
}

/// A column, a row, a width and a height.
pub type Pane = (usize, usize, usize, usize);

/// What a window has to paint itself. Places are cells on the screen.
#[derive(Clone, Debug, PartialEq)]
pub enum Bleeding {
    /// `:blood` turned blood mode on, with the cursor at this place.
    Spill((usize, usize)),
    /// `:blood` turned it off again.
    Drain((usize, usize)),
    /// Spills and flows back by itself. The theme stays.
    Visit((usize, usize)),
    Moment {
        moment: Moment,
        pane: Pane,
    },
}

enum Flow {
    /// Blood pours out of the cursor and soaks the page.
    Spill,
    /// Blood runs back into the cursor.
    Return,
    /// Small wounds on a page that is already in blood mode.
    Moments,
}

/// A drop on its way back into a wound.
struct Thread {
    x: f32,
    y: f32,
    home: (f32, f32),
    leaves_at: f32,
    takes: f32,
    bend: f32,
}

impl Thread {
    /// The place after the share `t` of the way home.
    fn at(&self, t: f32) -> (f32, f32) {
        let away = 1.0 - t * t * (1.6 - 0.6 * t);
        let (x, y) = self.home;
        let (dx, dy) = (self.x - x, self.y - y);
        let (sin, cos) = (self.bend * (t * 2.4).min(1.0)).sin_cos();
        (
            x + (dx * cos - dy * sin) * away,
            y + (dx * sin + dy * cos) * away,
        )
    }
}

/// A wound that swells and closes again.
struct Swell {
    x: f32,
    y: f32,
    at: f32,
    size: f32,
    width: f32,
}

/// A letter that lost its hold on the page.
pub struct Letter {
    pub glyph: String,
    pub x: f32,
    pub y: f32,
    velocity: (f32, f32),
    born: f32,
    falls_at: f32,
    dies_at: f32,
}

impl Letter {
    /// From 0 when it was cut to 1 when it is gone.
    pub fn age(&self, clock: f32) -> f32 {
        ((clock - self.born) / (self.dies_at - self.born)).clamp(0.0, 1.0)
    }
}

pub struct Blood {
    width: usize,
    height: usize,
    flow: Flow,
    fluid: Fluid,
    threads: Vec<Thread>,
    swells: Vec<Swell>,
    letters: Vec<Letter>,
    /// When blood reached each cell.
    reached: Vec<f32>,
    /// How long each cell takes to soak its neighbors.
    absorbs: Vec<f32>,
    /// Center of the cursor's cell when the motion started.
    heart: (f32, f32),
    clock: f32,
    /// Seconds between the last two pictures.
    elapsed: f32,
    /// Flying drops with a higher rank than this are left out.
    shown: f32,
    /// Only the calm look dries. Otherwise each picture shows the drops of its moment.
    drying: Option<Drying>,
    /// A visit flows back by itself, into the cell where it came from.
    turns_back: Option<(usize, usize)>,
    ends_at: f32,
    poured: usize,
    dice: Dice,
    started: Instant,
    last_step: Instant,
}

fn middle(column: usize, row: usize) -> (f32, f32) {
    (column as f32 + 0.5, row as f32 * 2.0 + 1.0)
}

/// Two beats, the second one stronger.
fn beats(x: f32, y: f32, from: f32) -> [Swell; 2] {
    [(0.12, 1.6), (0.42, 3.0)].map(|(after, size)| Swell {
        x,
        y,
        at: from + after,
        size,
        width: 0.085,
    })
}

impl Blood {
    fn new(width: usize, height: usize, floor: usize, flow: Flow, now: Instant) -> Self {
        Self {
            width,
            height,
            flow,
            fluid: Fluid::new(width, floor * 2),
            threads: Vec::new(),
            swells: Vec::new(),
            letters: Vec::new(),
            reached: Vec::new(),
            absorbs: Vec::new(),
            heart: (0.0, 0.0),
            clock: 0.0,
            elapsed: 0.0,
            shown: 1.0,
            drying: None,
            turns_back: None,
            ends_at: 0.0,
            poured: 0,
            dice: Dice::new(0x5eed),
            started: now,
            last_step: now,
        }
    }

    /// Blood bursts out of the cell `wound` and covers a page of `width` by `height`.
    pub fn spill(width: usize, height: usize, wound: (usize, usize), now: Instant) -> Self {
        let floor = height.saturating_sub(2);
        let mut blood = Self::new(width, height, floor, Flow::Spill, now);
        blood.heart = middle(wound.0, wound.1);
        blood
            .swells
            .extend(beats(blood.heart.0, blood.heart.1, 0.0));
        blood.ends_at = SPILL_END;
        blood.reached = vec![f32::INFINITY; width * height];
        blood.absorbs = (0..width * height)
            .map(|_| blood.dice.between(0.02, 1.0).powi(2) * 0.42 + 0.03)
            .collect();
        blood
    }

    /// A spill that is followed by its way back. The page stays the same.
    pub fn visit(width: usize, height: usize, wound: (usize, usize), now: Instant) -> Self {
        Self {
            turns_back: Some(wound),
            ..Self::spill(width, height, wound, now)
        }
    }

    pub fn is_visit(&self) -> bool {
        self.turns_back.is_some()
    }

    /// Whether `way_back` has to follow now.
    pub fn turns_back(&self) -> bool {
        self.is_visit() && self.clock >= self.ends_at
    }

    pub fn way_back(&self, solid: &[bool], now: Instant) -> Self {
        let wound = self.turns_back.unwrap_or_default();
        Self::drain(self.width, self.height, solid, wound, now)
    }

    /// The opposite of `spill`. `solid` marks the cells with text, where most drops start.
    pub fn drain(
        width: usize,
        height: usize,
        solid: &[bool],
        wound: (usize, usize),
        now: Instant,
    ) -> Self {
        let mut blood = Self::new(width, height, height, Flow::Return, now);
        let heart = middle(wound.0, wound.1);
        blood.heart = heart;
        blood.ends_at = RETURN_END;
        let far = (width as f32).hypot(height as f32 * 2.0);
        for (index, solid) in solid.iter().enumerate() {
            let (x, y) = middle(index % width, index / width);
            let distance = (x - heart.0).hypot(y - heart.1) / far;
            let leaves_at = (1.0 - distance) * 0.75 + blood.dice.between(0.0, 0.18);
            blood.reached.push(leaves_at);
            if blood.dice.unit() < if *solid { 0.42 } else { 0.05 } {
                let angle = (y - heart.1).atan2(x - heart.0);
                blood.threads.push(Thread {
                    x,
                    y,
                    home: heart,
                    leaves_at,
                    takes: blood.dice.between(0.55, 0.8),
                    // Neighbors bend the same way, so drops gather into veins.
                    bend: 0.75 * (angle * 7.0).sin(),
                });
            }
        }
        blood
    }

    /// Waits for moments. Nothing falls below the row `floor`.
    pub fn moments(width: usize, height: usize, floor: usize, now: Instant) -> Self {
        Self::new(width, height, floor, Flow::Moments, now)
    }

    pub fn takes_moments(&self) -> bool {
        matches!(self.flow, Flow::Moments)
    }

    pub fn returns(&self) -> bool {
        matches!(self.flow, Flow::Return)
    }

    pub fn clock(&self) -> f32 {
        self.clock
    }

    /// Seconds since blood reached a cell. Negative while the cell still waits for it.
    pub fn since(&self, cell: usize) -> f32 {
        self.reached
            .get(cell)
            .map_or(f32::INFINITY, |reached| self.clock - reached)
    }

    pub fn letters(&self) -> &[Letter] {
        &self.letters
    }

    pub fn is_over(&self, now: Instant) -> bool {
        self.clock >= self.ends_at || now.duration_since(self.started) > GIVE_UP
    }

    pub fn add(&mut self, moment: Moment, now: Instant) {
        // Every moment gets its full time, also when many follow each other.
        self.started = now;
        let clock = self.clock;
        let lasts = match moment {
            Moment::Cut(letters) => self.cut(letters),
            Moment::Error(column, row) => {
                let (x, y) = middle(column, row);
                self.swells.push(Swell {
                    x,
                    y,
                    at: clock + 0.22,
                    size: 2.4,
                    width: 0.16,
                });
                for index in 0..22 {
                    // The wound drips for a moment instead of bursting.
                    let wait = 0.12 + index as f32 * 0.03;
                    let side = self.dice.between(-0.9, 0.9);
                    let life = self.dice.between(0.8, 1.3);
                    self.fluid
                        .seep(x + side, y + 0.6, (side * 2.0, 0.0), clock + wait, life);
                }
                2.2
            }
            Moment::Fixed(column, row) => {
                let home = middle(column, row);
                for index in 0..34 {
                    let angle = index as f32 * 2.4;
                    let reach = self.dice.between(3.0, 9.0);
                    self.threads.push(Thread {
                        x: home.0 + angle.cos() * reach * 1.4,
                        y: home.1 + angle.sin() * reach,
                        home,
                        leaves_at: clock + self.dice.between(0.0, 0.25),
                        takes: self.dice.between(0.35, 0.55),
                        bend: 0.8,
                    });
                }
                self.swells.push(Swell {
                    x: home.0,
                    y: home.1,
                    at: clock + 0.72,
                    size: 1.8,
                    width: 0.12,
                });
                1.1
            }
            Moment::Saved(column, row) => {
                let (x, y) = middle(column, row);
                self.swells.extend(beats(x, y, clock));
                0.8
            }
        };
        let dries = self.drying.map_or(0.0, |_| Drying::SLOW.time());
        self.ends_at = self.ends_at.max(clock + lasts + dries);
    }

    fn cut(&mut self, letters: Vec<(usize, usize, String)>) -> f32 {
        let clock = self.clock;
        let free = MAX_LETTERS.saturating_sub(self.letters.len());
        let count = letters.len().min(free);
        let drops = if self.drying.is_some() {
            let cells = self.width * self.fluid.floor / 2;
            let most = (cells / CELLS_PER_DROP).clamp(*CALM_DROPS.start(), *CALM_DROPS.end());
            most.saturating_sub(self.fluid.len()).min(count * 5)
        } else {
            let room = MAX_DROPS.saturating_sub(self.fluid.len()).min(MAX_WOUND);
            (room / letters.len().max(1)).min(5) * count
        };
        for (index, (column, row, glyph)) in letters.into_iter().take(free).enumerate() {
            let (x, y) = middle(column, row);
            for _ in index * drops / count..(index + 1) * drops / count {
                let speed = (self.dice.between(-4.0, 4.0), self.dice.between(-7.0, 3.0));
                let wait = self.dice.between(0.0, 0.28);
                let life = self.dice.between(0.7, 1.4);
                let side = self.dice.between(-0.5, 0.5);
                self.fluid.seep(x + side, y, speed, clock + wait, life);
            }
            let falls_at = clock + self.dice.between(0.03, 0.3);
            self.letters.push(Letter {
                glyph,
                x,
                y,
                velocity: (self.dice.between(-3.0, 3.0), self.dice.between(-6.0, 0.0)),
                born: clock,
                falls_at,
                dies_at: falls_at + self.dice.between(0.7, 1.2),
            });
        }
        1.8
    }

    /// Advances to `now` in fixed steps, so blood looks the same at any frame rate.
    /// `solid` marks the cells with text, and `field` gets the new surface.
    pub fn advance(&mut self, solid: &[bool], now: Instant, field: &mut Field) {
        let due = (now.duration_since(self.last_step).as_secs_f32() / STEP) as usize;
        if due == 0 {
            return;
        }
        self.last_step = if due > MAX_STEPS_PER_FRAME {
            now
        } else {
            self.last_step + Duration::from_secs_f32(due as f32 * STEP)
        };
        let before = self.clock;
        for _ in 0..due.min(MAX_STEPS_PER_FRAME) {
            self.step(solid);
        }
        self.elapsed = self.clock - before;
        self.drops(|drop| field.splat(drop));
        let dry = field.settle(self.elapsed, self.drying);
        let waits = self.fluid.len() + self.threads.len() + self.letters.len() > 0
            || (self.swells.iter()).any(|swell| self.clock < swell.at + swell.width * 3.0);
        if self.drying.is_some() && self.takes_moments() && dry && !waits {
            self.ends_at = self.clock;
        }
        if matches!(self.flow, Flow::Spill) {
            self.soak(field);
        }
    }

    fn step(&mut self, solid: &[bool]) {
        self.clock += STEP;
        let (width, clock) = (self.width, self.clock);
        if matches!(self.flow, Flow::Spill) {
            let total = (width * self.fluid.floor * 13 / 100).clamp(120, 4200);
            let poured = (smooth(BURST, POUR_END, clock).powf(0.8) * total as f32) as usize;
            if poured > self.poured {
                let (x, y) = self.heart;
                self.fluid
                    .erupt(x, y, poured - self.poured, clock, SPILL_END - 0.1);
                self.poured = poured;
            }
        }
        self.fluid.step(clock, |x, row| {
            solid.get(row * width + x).copied().unwrap_or(false)
        });
        let (gravity, floor) = (self.fluid.gravity * 0.8, self.fluid.floor as f32);
        for letter in &mut self.letters {
            if clock >= letter.falls_at {
                letter.velocity.1 += gravity * STEP;
                letter.x += letter.velocity.0 * STEP;
                letter.y += letter.velocity.1 * STEP;
            }
        }
        self.letters
            .retain(|letter| clock < letter.dies_at && letter.y < floor);
        self.threads
            .retain(|thread| clock < thread.leaves_at + thread.takes);
    }

    /// The calm look: every drop leaves a trail that dries slowly.
    pub fn calm(self) -> Self {
        self.dries(Drying::SLOW)
    }

    /// The calm look for a painter that shows single round drops. They would flicker if
    /// many of them crossed one place, so most of the drops that fly are left out.
    pub fn calm_with_round_drops(mut self) -> Self {
        // In a tall window drops fall faster, and more of them cross each place.
        let floor = self.fluid.floor.max(1) as f32;
        self.shown = (4.6 / floor).min(0.095);
        if matches!(self.flow, Flow::Spill) {
            // From the first lines, all drops fly through a narrow band under the edge.
            self.shown *= 0.5 + 0.5 * smooth(0.0, 0.3, self.heart.1 / floor);
        }
        self.dries(Drying::QUICK)
    }

    fn dries(mut self, drying: Drying) -> Self {
        self.ends_at += drying.time();
        self.drying = Some(drying);
        self
    }

    /// `None` when this isn't the calm look.
    pub fn drying(&self) -> Option<Drying> {
        self.drying
    }

    /// Every drop at this moment. Drops whose soft disks overlap are one surface.
    pub fn drops(&self, mut put: impl FnMut(Drop)) {
        let clock = self.clock;
        let calm = self.drying.is_some();
        let mut put = |mut drop: Drop| {
            if !calm {
                (drop.path, drop.fast) = ((0.0, 0.0), 0.0);
            } else if drop.rank > self.shown {
                drop.strength *= 1.0 - drop.fast;
            }
            if drop.strength > 0.0 {
                put(drop);
            }
        };
        self.fluid.drops(clock, self.elapsed, !calm, &mut put);
        let elapsed = self.elapsed.max(STEP);
        for thread in &self.threads {
            let t = (clock - thread.leaves_at) / thread.takes;
            if !(0.0..1.0).contains(&t) {
                continue;
            }
            let (x, y) = thread.at(t);
            let before = thread.at((t - self.elapsed / thread.takes).max(0.0));
            let path = (x - before.0, y - before.1);
            put(Drop {
                x,
                y,
                path,
                fast: self.fluid.fast(path.0 / elapsed, path.1 / elapsed),
                radius: 1.6 - 0.35 * t,
                strength: 0.75,
                rank: rank(thread.takes),
            });
        }
        let mut swell = |x: f32, y: f32, size: f32| {
            if size > 0.3 {
                put(Drop {
                    x,
                    y,
                    path: (0.0, 0.0),
                    fast: 0.0,
                    radius: size + 1.0,
                    strength: 1.6,
                    rank: 0.0,
                });
            }
        };
        for beat in &self.swells {
            let size = beat.size * (-((clock - beat.at) / beat.width).powi(2)).exp();
            swell(beat.x, beat.y, size);
        }
        let (x, y) = self.heart;
        match self.flow {
            // After the last beat the wound stays open until everything is out.
            Flow::Spill => {
                let open = smooth(0.5, BURST, clock) * (1.0 - smooth(POUR_END, 2.1, clock));
                swell(x, y, open * 2.6);
            }
            Flow::Return => {
                let full = smooth(0.6, 1.4, clock) * (1.0 - smooth(1.5, RETURN_END, clock));
                swell(x, y, full * 3.6);
            }
            Flow::Moments => {}
        }
    }

    /// Spreads blood from cell to cell, the way ink runs through paper.
    fn soak(&mut self, field: &Field) {
        let (width, height, clock) = (self.width, self.height, self.clock);
        let hurry = 1.0 - 0.93 * smooth(SOAK_ALL - 0.9, SOAK_ALL, clock);
        for row in 0..height {
            for column in 0..width {
                let index = row * width + column;
                if self.reached[index] <= clock {
                    continue;
                }
                let (x, y) = (column as isize * 2, row as isize * 2);
                let wet = [(0, 0), (1, 0), (0, 1), (1, 1)]
                    .iter()
                    .any(|(dx, dy)| field.at(x + dx, y + dy) > 0.5);
                let wait = self.absorbs[index] * hurry;
                let ripe =
                    |neighbor: usize, slower: f32| clock - self.reached[neighbor] > wait * slower;
                let soaked = (clock > BURST)
                    && ((row > 0 && ripe(index - width, 1.0))
                        || (column > 0 && ripe(index - 1, 1.3))
                        || (column + 1 < width && ripe(index + 1, 1.3))
                        || (row + 1 < height && ripe(index + width, 3.0)));
                if wet || soaked {
                    self.reached[index] = clock;
                }
            }
        }
    }
    /// Acts as if `passed` more time went by.
    #[cfg(test)]
    pub(super) fn rewind(&mut self, passed: Duration) {
        self.started -= passed;
        self.last_step -= passed;
    }
}
