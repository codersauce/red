//! Counts how often places on the screen change, for tests.
//!
//! WCAG 2.2 allows three flashes in a second if they fill more than a quarter of a part
//! of the screen. A flash is a pair of opposite changes, in brightness or in saturated
//! red. Counting the changes at each place keeps apart a drop that moves on and a
//! place that flickers.

use std::collections::VecDeque;

/// Pictures in a second.
pub const RATE: usize = 60;
/// More turns than this in a second are more than three flashes.
const ALLOWED_TURNS: usize = 6;

#[derive(Clone, Copy, Default)]
struct Place {
    low: f32,
    high: f32,
    up: Option<bool>,
    red: bool,
}

struct Kind {
    step: f32,
    /// Between brighter colors than this no change counts.
    darkest: f32,
    places: Vec<Place>,
    /// Of the last second.
    turns: VecDeque<Vec<bool>>,
    counts: Vec<usize>,
}

/// The worst second so far.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Worst {
    /// Flashes in a second at the worst place.
    pub flashes: f32,
    /// The largest share of a part of the screen with more than three.
    pub share: f32,
    /// When that was, in seconds.
    pub at: f32,
}

pub struct Flashes {
    width: usize,
    height: usize,
    kinds: [Kind; 2],
    frame: usize,
    pub worst: Worst,
}

fn linear(value: u8) -> f32 {
    let value = f32::from(value) / 255.0;
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

impl Kind {
    fn frame(&mut self, values: impl Iterator<Item = (f32, bool)>) {
        let first = self.places.is_empty();
        let mut turned = Vec::new();
        for (index, (value, red)) in values.enumerate() {
            if first {
                self.places.push(Place {
                    low: value,
                    high: value,
                    up: None,
                    red,
                });
                turned.push(false);
                continue;
            }
            let place = &mut self.places[index];
            place.red |= red;
            let up = value - place.low >= self.step && place.low < self.darkest;
            let down = place.high - value >= self.step && value < self.darkest;
            let turn =
                place.red && (up && place.up != Some(true) || down && place.up != Some(false));
            if turn {
                *place = Place {
                    low: value,
                    high: value,
                    up: Some(up && place.up != Some(true)),
                    red,
                };
            }
            place.low = place.low.min(value);
            place.high = place.high.max(value);
            turned.push(turn);
        }
        self.counts.resize(turned.len(), 0);
        if self.turns.len() == RATE {
            for (count, turned) in self.counts.iter_mut().zip(&self.turns[0]) {
                *count -= usize::from(*turned);
            }
            self.turns.pop_front();
        }
        for (count, turned) in self.counts.iter_mut().zip(&turned) {
            *count += usize::from(*turned);
        }
        self.turns.push_back(turned);
    }
}

impl Flashes {
    pub fn new(width: usize, height: usize) -> Self {
        let kind = |step, darkest| Kind {
            step,
            darkest,
            places: Vec::new(),
            turns: VecDeque::new(),
            counts: Vec::new(),
        };
        Self {
            width,
            height,
            kinds: [kind(0.1, 0.8), kind(20.0, f32::INFINITY)],
            frame: 0,
            worst: Worst::default(),
        }
    }

    /// Takes the next picture, row by row.
    pub fn frame(&mut self, picture: &[[u8; 3]]) {
        assert_eq!(picture.len(), self.width * self.height);
        let colors = || picture.iter().map(|color| color.map(linear));
        self.kinds[0].frame(colors().map(|[r, g, b]| (0.2126 * r + 0.7152 * g + 0.0722 * b, true)));
        self.kinds[1].frame(colors().map(|[r, g, b]| {
            let red = r > 0.02 && r / (r + g + b) >= 0.8;
            ((r - g - b).max(0.0) * 320.0, red)
        }));
        self.frame += 1;
        for kind in &self.kinds {
            let most = kind.counts.iter().copied().max().unwrap_or(0);
            self.worst.flashes = self.worst.flashes.max(most as f32 / 2.0);
            let share = if most > ALLOWED_TURNS {
                self.share(&kind.counts)
            } else {
                0.0
            };
            if share > self.worst.share {
                self.worst.share = share;
                self.worst.at = self.frame as f32 / RATE as f32;
            }
        }
    }

    /// The largest share of places over the limit in any part of the screen that is a
    /// third as wide and a third as tall.
    fn share(&self, counts: &[usize]) -> f32 {
        let (width, height) = (self.width, self.height);
        let (part_width, part_height) = (width.div_ceil(3), height.div_ceil(3));
        let mut sums = vec![0_usize; (width + 1) * (height + 1)];
        for y in 0..height {
            let mut row = 0;
            for x in 0..width {
                row += usize::from(counts[y * width + x] > ALLOWED_TURNS);
                sums[(y + 1) * (width + 1) + x + 1] = sums[y * (width + 1) + x + 1] + row;
            }
        }
        let mut most = 0;
        for y in 0..=height - part_height {
            for x in 0..=width - part_width {
                let above = y * (width + 1) + x;
                let below = (y + part_height) * (width + 1) + x;
                most = most.max(
                    sums[below + part_width] + sums[above] - sums[below] - sums[above + part_width],
                );
            }
        }
        most as f32 / (part_width * part_height) as f32
    }
}

#[test]
fn counts_pairs_of_changes_in_a_second() {
    for (each_second, flashes) in [(2, 2.0), (5, 5.0)] {
        let mut meter = Flashes::new(9, 9);
        for frame in 0..2 * RATE {
            let on = frame * each_second * 2 / RATE % 2 == 1;
            meter.frame(&[[if on { 255 } else { 0 }, 0, 0]; 81]);
        }
        assert_eq!(meter.worst.flashes, flashes);
        assert_eq!(meter.worst.share, if flashes > 3.0 { 1.0 } else { 0.0 });
    }
}
