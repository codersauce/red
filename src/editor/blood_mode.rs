//! `:blood` spills blood over the page and leaves the editor in the Blood theme.
//!
//! The spill never touches editor state. Every frame is composed on a copy of the
//! finished cell buffer just before it is compared with the terminal, so typing,
//! scrolling and the cursor keep working under it. Text stays legible: blood tints
//! the cells behind words and only draws shapes in blank ones.

mod fluid;
#[cfg(test)]
mod tests;

use std::time::{Duration, Instant};

use super::{rendering::resolve_cell_colors, Editor};
use crate::{
    color::{mix_color, Color},
    highlighter::Highlighter,
    theme::{Style, Theme},
    ui::{render_buffer::RenderBuffer, ScreenRect},
    unicode_utils::display_width,
};
use fluid::{smooth, Dice, Field, Fluid, STEP};

const THEME: &str = "blood.json";
const FRAME: Duration = Duration::from_millis(16);
/// A slow terminal gets slower blood instead of large jumps, but only for so long.
const MAX_STEPS_PER_FRAME: usize = 6;
const GIVE_UP: Duration = Duration::from_secs(9);

/// The cursor beats twice, then bursts.
const BURST: f32 = 0.62;
const POUR_END: f32 = 1.7;
const SOAK_ALL: f32 = 2.7;
const SPILL_END: f32 = 4.6;
const RETURN_END: f32 = 1.9;

const INK: Color = rgb(0x0a, 0x0a, 0x0a);
const CLOT: Color = rgb(0x5c, 0x08, 0x16);
const BLOOD: Color = rgb(0xdc, 0x1f, 0x3a);
const FRESH: Color = rgb(0xff, 0x42, 0x58);
const GLINT: Color = rgb(0xff, 0xe4, 0xdc);

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::Rgb { r, g, b }
}

#[derive(Default)]
pub(super) struct BloodMode {
    /// The theme to give back, and the Blood theme that replaced it.
    worn: Option<(Theme, Theme)>,
    motion: Option<Box<Motion>>,
}

enum Flow {
    /// Blood pours out of the cursor.
    Spill(Fluid),
    /// Blood runs back into the cursor.
    Return(Vec<Thread>),
}

/// A drop on its way home.
struct Thread {
    x: f32,
    y: f32,
    leaves_at: f32,
    takes: f32,
    bend: f32,
}

struct Motion {
    flow: Flow,
    /// The last frame in the old theme. Cells keep its colors until blood reaches them.
    before: RenderBuffer,
    before_style: Style,
    /// When blood reached each cell.
    reached: Vec<f32>,
    /// How long each cell takes to soak its neighbors.
    absorbs: Vec<f32>,
    solid: Vec<bool>,
    /// Center of the cursor's cell when the motion started, in pixels.
    heart: (f32, f32),
    field: Field,
    frame: RenderBuffer,
    clock: f32,
    poured: usize,
    started: Instant,
    last_step: Instant,
    last_frame: Option<Instant>,
}

/// Marks cells that hold part of a glyph.
fn glyphs(buffer: &RenderBuffer, solid: &mut Vec<bool>) {
    solid.clear();
    solid.resize(buffer.cells.len(), false);
    for (index, cell) in buffer.cells.iter().enumerate() {
        if cell.c != ' ' {
            let end = (index + display_width(&cell.text).max(1)).min(solid.len());
            solid[index..end].fill(true);
        }
    }
}

/// Nearby shades look the same, and equal cells are not sent to the terminal again.
fn coarse(color: Color) -> Color {
    match color {
        Color::Rgb { r, g, b } => rgb(r & !3, g & !3, b & !3),
        color => color,
    }
}

impl Motion {
    fn new(
        before: RenderBuffer,
        before_style: Style,
        wound: (usize, usize),
        returning: bool,
        now: Instant,
    ) -> Self {
        let (width, height) = (before.width, before.height);
        let heart = (wound.0 as f32 + 0.5, wound.1 as f32 * 2.0 + 1.0);
        let mut dice = Dice::new(0x5eed);
        let absorbs = (0..width * height)
            .map(|_| dice.between(0.02, 1.0).powi(2) * 0.42 + 0.03)
            .collect();
        let mut solid = Vec::new();
        glyphs(&before, &mut solid);
        let mut reached = vec![f32::INFINITY; width * height];
        let flow = if returning {
            let far = (width as f32).hypot(height as f32 * 2.0);
            let mut threads = Vec::new();
            for (index, reached) in reached.iter_mut().enumerate() {
                let (x, y) = (
                    (index % width) as f32 + 0.5,
                    (index / width) as f32 * 2.0 + 1.0,
                );
                let distance = (x - heart.0).hypot(y - heart.1) / far;
                let leaves_at = (1.0 - distance) * 0.75 + dice.between(0.0, 0.18);
                *reached = leaves_at;
                if dice.unit() < if solid[index] { 0.42 } else { 0.05 } {
                    let angle = (y - heart.1).atan2(x - heart.0);
                    threads.push(Thread {
                        x,
                        y,
                        leaves_at,
                        takes: dice.between(0.55, 0.8),
                        // Neighbors bend the same way, so drops gather into veins.
                        bend: 0.75 * (angle * 7.0).sin(),
                    });
                }
            }
            Flow::Return(threads)
        } else {
            Flow::Spill(Fluid::new(width, height.saturating_sub(2) * 2))
        };
        Self {
            flow,
            before_style,
            reached,
            absorbs,
            solid,
            heart,
            field: Field::new(width, height),
            frame: before.clone(),
            before,
            clock: 0.0,
            poured: 0,
            started: now,
            last_step: now,
            last_frame: None,
        }
    }

    fn length(&self) -> f32 {
        match self.flow {
            Flow::Spill(_) => SPILL_END,
            Flow::Return(_) => RETURN_END,
        }
    }

    fn is_over(&self, now: Instant) -> bool {
        self.clock >= self.length() || now.duration_since(self.started) > GIVE_UP
    }

    fn fits(&self, live: &RenderBuffer) -> bool {
        (live.width, live.height) == (self.before.width, self.before.height)
    }

    /// Advances to `now` in fixed steps, so the spill looks the same at any frame rate.
    fn advance(&mut self, live: &RenderBuffer, now: Instant) {
        // Text can change between two steps, and `compose` must not draw over it.
        glyphs(live, &mut self.solid);
        let due = (now.duration_since(self.last_step).as_secs_f32() / STEP) as usize;
        if due == 0 {
            return;
        }
        self.last_step = if due > MAX_STEPS_PER_FRAME {
            now
        } else {
            self.last_step + Duration::from_secs_f32(due as f32 * STEP)
        };
        for _ in 0..due.min(MAX_STEPS_PER_FRAME) {
            self.step();
        }
        self.paint_field();
        self.soak();
    }

    fn step(&mut self) {
        self.clock += STEP;
        let width = self.before.width;
        let Flow::Spill(fluid) = &mut self.flow else {
            return;
        };
        let total = (width * fluid.floor * 13 / 100).clamp(120, 4200);
        let poured = (smooth(BURST, POUR_END, self.clock).powf(0.8) * total as f32) as usize;
        if poured > self.poured {
            let (x, y) = self.heart;
            fluid.erupt(x, y, poured - self.poured, self.clock, SPILL_END - 0.1);
            self.poured = poured;
        }
        let solid = &self.solid;
        fluid.step(self.clock, |x, row| {
            solid.get(row * width + x).copied().unwrap_or(false)
        });
    }

    fn paint_field(&mut self) {
        self.field.clear();
        let (x, y) = self.heart;
        let clock = self.clock;
        let swell = match &self.flow {
            Flow::Spill(fluid) => {
                self.field.beads(fluid, clock);
                // Two beats, each stronger than the last, then the wound closes.
                let beat = |at: f32, size: f32| size * (-((clock - at) / 0.085).powi(2)).exp();
                let open = smooth(0.5, BURST, clock) * (1.0 - smooth(POUR_END, 2.1, clock));
                beat(0.12, 1.6) + beat(0.42, 3.0) + open * 2.6
            }
            Flow::Return(threads) => {
                for thread in threads {
                    let t = (clock - thread.leaves_at) / thread.takes;
                    if !(0.0..1.0).contains(&t) {
                        continue;
                    }
                    let pull = t * t * (1.6 - 0.6 * t);
                    let (dx, dy) = (thread.x - x, thread.y - y);
                    let (sin, cos) = (thread.bend * (t * 2.4).min(1.0)).sin_cos();
                    let away = 1.0 - pull;
                    self.field.splat(
                        x + (dx * cos - dy * sin) * away,
                        y + (dx * sin + dy * cos) * away,
                        1.6 - 0.35 * t,
                        0.75,
                    );
                }
                smooth(0.6, 1.4, clock) * (1.0 - smooth(1.5, RETURN_END, clock)) * 3.6
            }
        };
        if swell > 0.3 {
            self.field.splat(x, y, swell + 1.0, 1.6);
        }
    }

    /// Spreads blood from cell to cell, the way ink runs through paper.
    fn soak(&mut self) {
        if matches!(self.flow, Flow::Return(_)) {
            return;
        }
        let (width, height) = (self.before.width, self.before.height);
        let clock = self.clock;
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
                    .any(|(dx, dy)| self.field.at(x + dx, y + dy) > 0.5);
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

    /// Lit from the upper left. The surface comes from the slope of the field.
    fn shade(&self, x: isize, y: isize) -> Option<(f32, Color)> {
        let amount = self.field.at(x, y);
        let cover = smooth(0.34, 0.62, amount);
        if cover <= 0.02 {
            return None;
        }
        let lift = |value: f32| value.min(2.2);
        let slope_x = lift(self.field.at(x - 2, y)) - lift(self.field.at(x + 2, y));
        let slope_y = lift(self.field.at(x, y - 1)) - lift(self.field.at(x, y + 1));
        let steep = slope_x.hypot(slope_y);
        // How well the surface faces the light, from -1 to 1.
        let facing = -(0.6 * slope_x + 0.8 * slope_y) / steep.max(0.35);
        let steep = steep.min(1.6) / 1.6;
        let depth = smooth(1.2, 3.6, amount);
        let mut color = mix_color(BLOOD, CLOT, 0.1 + 0.4 * depth);
        if facing > 0.0 {
            color = mix_color(color, FRESH, (facing * steep * 1.1).min(1.0));
            let gleam = smooth(0.93, 1.0, facing) * smooth(0.45, 0.8, steep);
            color = mix_color(color, GLINT, gleam * 0.8);
        } else {
            color = mix_color(color, CLOT, (-facing * steep * 0.95).min(0.8));
        }
        Some((cover, color))
    }

    /// Paints this moment over `live`, except for the cells in `kept`.
    fn compose(&mut self, live: &RenderBuffer, live_style: &Style, kept: &[ScreenRect]) {
        self.frame.cells.clone_from(&live.cells);
        let width = live.width;
        let returning = matches!(self.flow, Flow::Return(_));
        for index in 0..live.cells.len() {
            let (column, row) = (index % width, index / width);
            let cell = &live.cells[index];
            let (mut fg, mut bg) = resolve_cell_colors(&cell.style, live_style);
            let mut changed = false;
            let since = self.clock - self.reached[index];
            if since < 0.0 {
                // Text that changed since then has no old colors of its own, so it
                // gets the plain ones of the old page.
                let old = &self.before.cells[index];
                let style = if old.text == cell.text {
                    &old.style
                } else {
                    &self.before_style
                };
                (fg, bg) = resolve_cell_colors(style, &self.before_style);
                changed = true;
            } else {
                let cooling = if returning { 0.35 } else { 0.8 };
                let heat = 1.0 - smooth(0.08, cooling, since);
                if heat > 0.01 {
                    // White paper shows fresh red, and a dark page only a clot.
                    let (word, page) =
                        resolve_cell_colors(&self.before.cells[index].style, &self.before_style);
                    let white = brightness(page).max(brightness(bg));
                    let stain = mix_color(CLOT, BLOOD, white * 0.9);
                    fg = mix_color(fg, mix_color(FRESH, INK, white), heat);
                    bg = mix_color(bg, stain, heat * (0.55 + 0.45 * white));
                    let arrived = smooth(0.0, 0.12, since);
                    fg = mix_color(word, fg, arrived);
                    bg = mix_color(page, bg, arrived);
                    changed = true;
                }
            }

            let shades = [(0, 0), (1, 0), (0, 1), (1, 1)]
                .map(|(dx, dy)| self.shade(column as isize * 2 + dx, row as isize * 2 + dy));
            let painted = shades.iter().any(Option::is_some);
            if !painted && !changed {
                continue;
            }
            let colors =
                shades.map(|shade| shade.map_or(bg, |(cover, color)| mix_color(bg, color, cover)));
            let target = &mut self.frame.cells[index];
            if self.solid[index] || !painted {
                let cover = shades.iter().flatten().map(|shade| shade.0).sum::<f32>() / 4.0;
                target.style.bg = Some(coarse(average(&colors, 0b1111)));
                target.style.fg = Some(coarse(mix_color(fg, INK, smooth(0.3, 0.75, cover))));
            } else {
                let (block, ink, paper) = quarters(&colors);
                target.c = block;
                target.text.clear();
                target.text.push(block);
                target.style = Style {
                    fg: Some(coarse(ink)),
                    bg: Some(coarse(paper)),
                    ..Style::default()
                };
            }
        }
        for rect in kept {
            for y in rect.y..(rect.y + rect.height).min(live.height) {
                let cells =
                    y * width + rect.x.min(width)..y * width + (rect.x + rect.width).min(width);
                self.frame.cells[cells.clone()].clone_from_slice(&live.cells[cells]);
            }
        }
    }
}

/// Block elements by the quarters they fill: upper left, upper right, lower left and
/// lower right, from the lowest bit.
const BLOCKS: [char; 16] = [
    ' ', '▘', '▝', '▀', '▖', '▌', '▞', '▛', '▗', '▚', '▐', '▜', '▄', '▙', '▟', '█',
];

fn channels(color: Color) -> [i32; 3] {
    match color {
        Color::Rgb { r, g, b } | Color::Rgba { r, g, b, .. } => [r.into(), g.into(), b.into()],
    }
}

fn brightness(color: Color) -> f32 {
    let [r, g, b] = channels(color);
    (r * 30 + g * 59 + b * 11) as f32 / 25_500.0
}

fn average(colors: &[Color; 4], mask: usize) -> Color {
    let mut sum = [0; 3];
    let mut count = 0;
    for (index, color) in colors.iter().enumerate() {
        if mask & (1 << index) != 0 {
            count += 1;
            for (total, channel) in sum.iter_mut().zip(channels(*color)) {
                *total += channel;
            }
        }
    }
    let [r, g, b] = sum.map(|total| (total / count.max(1)) as u8);
    rgb(r, g, b)
}

fn distance(a: Color, b: Color) -> i32 {
    let (a, b) = (channels(a), channels(b));
    a.iter().zip(b).map(|(a, b)| (a - b) * (a - b)).sum()
}

/// A cell has only two colors. Splits its quarters around the two that differ most.
fn quarters(colors: &[Color; 4]) -> (char, Color, Color) {
    let mut far = (0, 0, 0);
    for a in 0..4 {
        for b in a + 1..4 {
            let apart = distance(colors[a], colors[b]);
            if apart > far.0 {
                far = (apart, a, b);
            }
        }
    }
    let (apart, a, b) = far;
    if apart < 48 {
        let color = average(colors, 0b1111);
        return (' ', color, color);
    }
    let mut mask = 0;
    for (index, color) in colors.iter().enumerate() {
        if distance(*color, colors[a]) <= distance(*color, colors[b]) {
            mask |= 1 << index;
        }
    }
    (
        BLOCKS[mask],
        average(colors, mask),
        average(colors, 0b1111 ^ mask),
    )
}

impl Editor {
    /// Whether the Blood theme is on because of `:blood`.
    pub(super) fn wears_blood(&self) -> bool {
        self.blood
            .worn
            .as_ref()
            .is_some_and(|(_, blood)| *blood == self.theme)
    }

    pub(super) fn blood_is_moving(&self) -> bool {
        self.blood.motion.is_some()
    }

    /// Turns blood mode on or off for this session. Returns the name of the new theme.
    pub(super) fn toggle_blood_mode(&mut self) -> anyhow::Result<String> {
        let returning = self.wears_blood();
        let before = self.previous_render_buffer.clone();
        let before_style = self.theme.style.clone();
        let name = if returning {
            let theme = match self.blood.worn.take() {
                Some((theme, _)) => theme,
                None => self.load_theme(&self.committed_theme)?,
            };
            let highlighter = Highlighter::with_registry(&theme, self.highlighter.registry())?;
            self.install_theme(theme, highlighter);
            self.committed_theme.clone()
        } else {
            let (theme, highlighter) = self.prepare_theme(THEME)?;
            self.blood.worn = Some((self.theme.clone(), theme.clone()));
            self.install_theme(theme, highlighter);
            THEME.to_string()
        };
        // Only a terminal paints composed frames. Revide and detached clients read the
        // editor's own cells, so they change theme at once.
        self.blood.motion = before
            .filter(|frame| {
                self.terminal_output_enabled
                    && !self.native_window
                    && !self.config.agent.reduced_motion
                    && frame.width > 0
                    && frame.height > 2
            })
            .map(|frame| {
                let wound = self
                    .render_cursor_position()
                    .filter(|(x, y)| *x < frame.width && *y < frame.height)
                    .unwrap_or((frame.width / 2, frame.height / 3));
                Box::new(Motion::new(
                    frame,
                    before_style,
                    wound,
                    returning,
                    Instant::now(),
                ))
            });
        Ok(name)
    }

    /// Sends a finished frame to the terminal, under any blood that is still moving.
    pub(super) fn present_frame(&mut self, buffer: &RenderBuffer) -> anyhow::Result<()> {
        let now = Instant::now();
        if let Some(mut motion) = self.blood.motion.take() {
            if motion.fits(buffer) && !motion.is_over(now) {
                motion.advance(buffer, now);
                // Writing to the cells of a picture erases it, or names another one in
                // tmux. The cursor has to be seen on every part of the page.
                let mut kept: Vec<_> = self.images.borrow().frame.rects().collect();
                if let Some((x, y)) = self
                    .last_rendered_cursor_position
                    .filter(|_| self.uses_synthetic_block_cursor())
                {
                    kept.push(ScreenRect {
                        x,
                        y,
                        width: 1,
                        height: 1,
                    });
                }
                motion.compose(buffer, &self.theme.style, &kept);
                motion.last_frame = Some(now);
                let result = self.flush_frame(&motion.frame);
                self.blood.motion = Some(motion);
                return result;
            }
        }
        self.flush_frame(buffer)
    }

    pub(super) fn service_blood(&mut self, buffer: &mut RenderBuffer) -> anyhow::Result<()> {
        let due = self
            .blood
            .motion
            .as_ref()
            .is_some_and(|motion| motion.last_frame.is_none_or(|last| last.elapsed() >= FRAME));
        if due && !self.render_is_deferred() {
            if self.force_full_redraw {
                // Pictures have to follow when every cell is written again.
                return self.render(buffer);
            }
            self.present_frame(buffer)?;
        }
        Ok(())
    }
}
