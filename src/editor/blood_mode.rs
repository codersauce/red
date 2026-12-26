//! `:blood` spills blood over the page and leaves the editor in the Blood theme.
//!
//! The spill never touches editor state. Every frame is composed on a copy of the
//! finished cell buffer just before it is compared with the terminal, so typing,
//! scrolling and the cursor keep working under it. Text stays legible: blood tints
//! the cells behind words and only draws shapes in blank ones.
//!
//! While blood mode is on, small moments bleed too: see `moments`. Someone's first
//! `.blood` file bleeds without being asked, once: see `first`.

mod first;
#[cfg(test)]
mod flashes;
mod flow;
mod fluid;
mod moments;
#[cfg(test)]
mod tests;

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use super::{rendering::resolve_cell_colors, Editor};
use crate::{
    buffer::BufferId,
    color::{ensure_minimum_contrast, mix_color, Color},
    highlighter::Highlighter,
    theme::{Style, Theme},
    ui::{render_buffer::RenderBuffer, ScreenRect},
    unicode_utils::display_width,
};
pub use flow::{Bleeding, Blood, Moment, Pane};
use fluid::smooth;
pub use fluid::{Drying, Field};
use moments::Watch;

const THEME: &str = "blood.json";
const FRAME: Duration = Duration::from_millis(16);
/// The contrast that WCAG asks for in normal text.
const READABLE: f32 = 4.5;

/// Less blood than this in a quarter of a cell doesn't show.
const EDGE: f32 = 0.34;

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
    watch: Watch,
    /// What Revide still has to paint.
    passed_on: Vec<Bleeding>,
    /// A `.blood` file that the user opened and maybe has not seen yet.
    opened: Option<BufferId>,
    /// Whether Revide would paint blood now.
    window_shows_blood: bool,
    remote: Remote,
}

/// Whether Red runs over SSH. Blood needs more frames than a connection may carry.
struct Remote(bool);

impl Default for Remote {
    fn default() -> Self {
        Self(crate::clipboard::over_ssh(|key| {
            std::env::var_os(key).is_some_and(|value| !value.is_empty())
        }))
    }
}

struct Motion {
    blood: Blood,
    /// The last frame in the old theme. Cells keep its colors until blood reaches them.
    before: RenderBuffer,
    before_style: Style,
    solid: Vec<bool>,
    /// Moments stay inside the window that they happened in.
    area: Option<ScreenRect>,
    field: Field,
    /// Colors of letters on blood. Only a few pairs exist, and each is slow to find.
    readable: HashMap<([i32; 3], [i32; 3]), Color>,
    frame: RenderBuffer,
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
    fn new(blood: Blood, before: RenderBuffer, before_style: Style) -> Self {
        Self {
            blood,
            before_style,
            solid: Vec::new(),
            area: None,
            field: Field::new(before.width, before.height),
            readable: HashMap::new(),
            frame: before.clone(),
            before,
            last_frame: None,
        }
    }

    /// Lets a visit flow back over the page as it is now.
    fn turn_back(&mut self, live: &RenderBuffer, style: &Style, now: Instant) {
        if !self.blood.turns_back() {
            return;
        }
        glyphs(live, &mut self.solid);
        let blood = self.blood.way_back(&self.solid, now).calm();
        *self = Self::new(blood, live.clone(), style.clone());
    }

    fn fits(&self, live: &RenderBuffer) -> bool {
        (live.width, live.height) == (self.before.width, self.before.height)
    }

    fn advance(&mut self, live: &RenderBuffer, now: Instant) {
        // Text can change between two steps, and `compose` must not draw over it.
        glyphs(live, &mut self.solid);
        self.blood.advance(&self.solid, now, &mut self.field);
    }

    fn is_wet(&self, column: usize, row: usize) -> bool {
        let (x, y) = (column as isize * 2, row as isize * 2);
        [(0, 0), (1, 0), (0, 1), (1, 1)]
            .iter()
            .any(|(dx, dy)| self.field.at(x + dx, y + dy) > EDGE)
    }

    /// Lit from the upper left. The surface comes from the slope of the field.
    fn shade(&self, x: isize, y: isize) -> Option<(f32, Color)> {
        let amount = self.field.at(x, y);
        let cover = smooth(EDGE, 0.62, amount);
        if cover <= 0.02 {
            return None;
        }
        let lift = |value: f32| value.min(2.2);
        let slope_x = lift(self.field.relief(x - 2, y)) - lift(self.field.relief(x + 2, y));
        let slope_y = lift(self.field.relief(x, y - 1)) - lift(self.field.relief(x, y + 1));
        let steep = slope_x.hypot(slope_y);
        // How well the surface faces the light, from -1 to 1.
        let facing = -(0.6 * slope_x + 0.8 * slope_y) / steep.max(0.35);
        let steep = steep.min(1.6) / 1.6;
        let (thin, deep) = if self.blood.drying().is_some() {
            (0.9, Drying::FULL)
        } else {
            (1.2, 3.6)
        };
        let depth = smooth(thin, deep, self.field.relief(x, y));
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
        let returning = self.blood.returns();
        // A spill also colors cells without blood. A moment has nothing to do there.
        let (columns, rows) = match self.area {
            None => (0..width, 0..live.height),
            Some(area) => {
                let (columns, rows) = self.field.wet();
                (
                    columns.start.max(area.x)..columns.end.min(area.x + area.width).min(width),
                    rows.start.max(area.y)..rows.end.min(area.y + area.height).min(live.height),
                )
            }
        };
        let cells = rows.flat_map(|row| columns.clone().map(move |column| (column, row)));
        for (column, row) in cells {
            let index = row * width + column;
            if self.area.is_some() && !self.is_wet(column, row) {
                continue;
            }
            let cell = &live.cells[index];
            let (mut fg, mut bg) = resolve_cell_colors(&cell.style, live_style);
            let mut changed = false;
            let since = self.blood.since(index);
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
                let page = coarse(average(&colors, 0b1111));
                // Calm blood lies deep, and dark letters disappear in it.
                let deep = self.blood.drying().is_some() && brightness(page) < 0.42;
                let under = if deep { GLINT } else { INK };
                let ink = coarse(mix_color(fg, under, smooth(0.3, 0.75, cover)));
                target.style.bg = Some(page);
                target.style.fg = Some(if self.area.is_some() {
                    // The user is working. Every word has to stay easy to read.
                    *self
                        .readable
                        .entry((channels(ink), channels(page)))
                        .or_insert_with(|| ensure_minimum_contrast(ink, page, READABLE))
                } else {
                    ink
                });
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
        self.compose_letters(width);
        for rect in kept {
            for y in rect.y..(rect.y + rect.height).min(live.height) {
                let cells =
                    y * width + rect.x.min(width)..y * width + (rect.x + rect.width).min(width);
                self.frame.cells[cells.clone()].clone_from_slice(&live.cells[cells]);
            }
        }
    }

    /// Cut letters fall behind the page. They keep away from the words, because a
    /// letter in the gap between two words would change what the line says.
    fn compose_letters(&mut self, width: usize) {
        let clock = self.blood.clock();
        for letter in self.blood.letters() {
            let (column, row) = (letter.x.floor(), (letter.y / 2.0).floor());
            if column < 0.0 || row < 0.0 {
                continue;
            }
            let (column, row) = (column as usize, row as usize);
            if self.area.is_none_or(|area| !area.contains(column, row)) {
                continue;
            }
            let index = row * width + column;
            let near = index - column.min(2)..=index + (width - 1 - column).min(2);
            if self.solid[near].contains(&true) {
                continue;
            }
            let age = letter.age(clock);
            let cell = &mut self.frame.cells[index];
            let page = cell.style.bg.unwrap_or(INK);
            // Red on red needs a light letter, and a fading one goes dark.
            let wet = distance(page, BLOOD) < distance(page, INK);
            let ink = if wet { GLINT } else { FRESH };
            cell.set_letter(&letter.glyph);
            cell.style.fg = Some(coarse(mix_color(ink, CLOT, smooth(0.55, 1.0, age))));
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
        let event = if returning {
            Bleeding::Drain
        } else {
            Bleeding::Spill
        };
        self.move_blood(event, before, before_style);
        self.blood.watch = Watch::new(self.blood.remote.0 && !self.native_window);
        Ok(name)
    }

    /// Starts blood at the cursor, over the page `before`.
    fn move_blood(
        &mut self,
        event: fn((usize, usize)) -> Bleeding,
        before: Option<RenderBuffer>,
        before_style: Style,
    ) {
        if self.native_window && !self.config.agent.reduced_motion {
            let wound = self.render_cursor_position().unwrap_or_default();
            self.blood.passed_on.push(event(wound));
        }
        // Only a terminal paints composed frames. Revide paints its own, and detached
        // clients read the editor's cells, so they change theme at once.
        self.blood.motion = before
            .filter(|frame| {
                self.terminal_output_enabled
                    && !self.native_window
                    && !self.config.agent.reduced_motion
                    && frame.width > 0
                    && frame.height > 2
            })
            .and_then(|frame| {
                let wound = self
                    .render_cursor_position()
                    .filter(|(x, y)| *x < frame.width && *y < frame.height)
                    .unwrap_or((frame.width / 2, frame.height / 3));
                let (width, height, now) = (frame.width, frame.height, Instant::now());
                let blood = match event(wound) {
                    Bleeding::Spill(wound) => Blood::spill(width, height, wound, now),
                    Bleeding::Visit(wound) => Blood::visit(width, height, wound, now),
                    Bleeding::Drain(wound) => {
                        let mut solid = Vec::new();
                        glyphs(&frame, &mut solid);
                        Blood::drain(width, height, &solid, wound, now)
                    }
                    Bleeding::Moment { .. } => return None,
                };
                Some(Box::new(Motion::new(
                    self.in_look(blood),
                    frame,
                    before_style,
                )))
            });
    }

    /// `blood` in the look that the user chose. A visit is always calm, because nobody
    /// asked for it.
    fn in_look(&self, blood: Blood) -> Blood {
        if self.config.calm_blood || blood.is_visit() {
            blood.calm()
        } else {
            blood
        }
    }

    /// Whether something bled that a window hasn't heard of. Taking it makes this false.
    pub(super) fn has_bleeding(&self) -> bool {
        !self.blood.passed_on.is_empty()
    }

    /// Revide has settings of its own, and pages that cover the editor.
    pub(super) fn set_window_shows_blood(&mut self, shows: bool) {
        self.blood.window_shows_blood = shows;
    }

    pub(super) fn take_bleeding(&mut self) -> Vec<Bleeding> {
        std::mem::take(&mut self.blood.passed_on)
    }

    /// Sends a finished frame to the terminal, under any blood that is still moving.
    pub(super) fn present_frame(&mut self, buffer: &RenderBuffer) -> anyhow::Result<()> {
        let now = Instant::now();
        if let Some(mut motion) = self.blood.motion.take() {
            if motion.fits(buffer) {
                motion.turn_back(buffer, &self.theme.style, now);
            }
            if motion.fits(buffer) && !motion.blood.is_over(now) && self.shows_moments(&motion) {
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
                if motion.area.is_some() {
                    kept.extend(&buffer.overlay_rects);
                }
                motion.compose(buffer, &self.theme.style, &kept);
                motion.last_frame = Some(now);
                let sending = Instant::now();
                self.flush_frame(&motion.frame)?;
                if motion.area.is_none() || self.blood.watch.keeps_up(sending.elapsed(), now) {
                    self.blood.motion = Some(motion);
                    return Ok(());
                }
            }
        }
        self.flush_frame(buffer)
    }

    pub(super) fn service_blood(&mut self, buffer: &mut RenderBuffer) -> anyhow::Result<()> {
        self.watch_errors();
        self.watch_first_file(buffer)?;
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
