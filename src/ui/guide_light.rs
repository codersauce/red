//! The guide's light: a spark that travels, and places that glow and cool down.
//!
//! Everything here is paint on a finished frame. Each effect is a function of the time
//! since it began, so it needs no steps, can be dropped at any moment, and never holds
//! up what it illustrates.

use std::time::{Duration, Instant};

use super::{RenderBuffer, ScreenRect};
use crate::{
    color::{concrete_rgb, ensure_minimum_contrast, mix_color, Color},
    theme::{SurfacePalette, Theme},
};

/// The layer unfolds out of the spark.
pub(crate) const WAKE: Duration = Duration::from_millis(320);
/// Leaving is quicker: the user is already elsewhere.
pub(crate) const LEAVE: Duration = Duration::from_millis(200);
/// From the layer to a place, or back.
pub(crate) const FLY: Duration = Duration::from_millis(210);
/// How long a place takes to cool down.
const COOL: Duration = Duration::from_millis(620);
/// Changed lines light up one after another.
const NEXT_LINE: Duration = Duration::from_millis(24);
/// Lines that get their own start. The rest light up with the last one.
const MOST_LINES: usize = 24;
const TYPED: Duration = Duration::from_millis(420);
const DIM: Duration = Duration::from_millis(170);
const BURST: Duration = Duration::from_millis(1150);
const SNOW: Duration = Duration::from_secs(7);

const HEAD: &str = "✦";

/// How far through `length` a moment is, from 0 to 1.
pub(crate) fn progress(since: Instant, now: Instant, length: Duration) -> f32 {
    (now.saturating_duration_since(since).as_secs_f32() / length.as_secs_f32()).min(1.0)
}

fn slow_down(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

/// Warm when something is done, cool when it is taken back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Ember,
    Ash,
}

/// The light's colors on the user's theme.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Glow {
    pub hot: Color,
    pub ember: Color,
    coal: Color,
    ash: Color,
    frost: Color,
    /// The layer's own background.
    pub surface: Color,
    /// What is behind cells that name no background.
    paper: Color,
}

impl Glow {
    pub fn new(theme: &Theme) -> Self {
        let rgb = |r, g, b| Color::Rgb { r, g, b };
        let paper = concrete_rgb(theme.style.bg, theme.concrete_popup_bg());
        let popup = theme.concrete_popup_bg();
        let light = popup.is_light();
        let (hot, ember, coal, ash, frost) = if light {
            (
                rgb(240, 138, 36),
                rgb(222, 74, 38),
                rgb(170, 40, 44),
                rgb(96, 122, 150),
                rgb(120, 160, 205),
            )
        } else {
            (
                rgb(255, 196, 112),
                rgb(255, 104, 58),
                rgb(158, 44, 48),
                rgb(132, 158, 184),
                rgb(205, 226, 248),
            )
        };
        // Lean towards the red that the theme already uses.
        let own_red = SurfacePalette::new(theme, &theme.ui_style.popup).error.fg;
        let own_red = concrete_rgb(own_red, ember);
        let ember = mix_color(ember, own_red, 0.25);
        Self {
            hot,
            ember,
            coal,
            ash,
            frost,
            surface: mix_color(popup, ember, if light { 0.025 } else { 0.045 }),
            paper,
        }
    }

    /// The ember as text on the layer.
    pub fn text(&self) -> Color {
        ensure_minimum_contrast(self.ember, self.surface, 4.5)
    }

    fn tone(&self, tone: Tone) -> (Color, Color) {
        match tone {
            Tone::Ember => (self.hot, self.ember),
            Tone::Ash => (self.frost, self.ash),
        }
    }
}

/// What the layer is doing, as far as its light is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mood {
    Listening,
    Thinking,
    /// The user is elsewhere, or has a serious question to answer.
    Quiet,
}

/// The layer as it was just drawn.
#[derive(Clone, Copy)]
pub(crate) struct Layer<'a> {
    pub rect: ScreenRect,
    /// The frame without it, needed only while it unfolds.
    pub before: Option<&'a RenderBuffer>,
    /// Where the spark comes from.
    pub from: Option<(usize, usize)>,
}

/// The light of the layer itself.
#[derive(Debug, Default)]
pub(crate) struct Light {
    /// Colors without movement.
    pub still: bool,
    waking: Option<Instant>,
    leaving: Option<Instant>,
    typed: Option<Instant>,
    /// Dimming goes from one value to the other since then.
    dim: Option<(f32, f32, Instant)>,
    burst: Option<Instant>,
    snow: Option<Instant>,
    epoch: Option<Instant>,
}

impl Light {
    pub fn wake(&mut self, now: Instant) {
        self.leaving = None;
        self.waking = (!self.still).then_some(now);
    }

    pub fn leave(&mut self, now: Instant) {
        self.waking = None;
        self.leaving = (!self.still).then_some(now);
        // Nobody would see them any more.
        (self.snow, self.burst, self.typed) = (None, None, None);
    }

    pub fn typed(&mut self, now: Instant) {
        self.typed = Some(now);
    }

    pub fn burst(&mut self, now: Instant) {
        self.burst = (!self.still).then_some(now);
    }

    pub fn snow(&mut self, now: Instant) {
        self.snow = (!self.still).then_some(now);
    }

    /// Any key ends what is only for show.
    pub fn skip(&mut self) -> bool {
        let waking = self.waking.take().is_some();
        let leaving = self.leaving.take().is_some();
        waking || leaving
    }

    pub fn is_waking(&self, now: Instant) -> bool {
        self.waking
            .is_some_and(|since| progress(since, now, WAKE) < 1.0)
    }

    /// Still visible after the layer was closed.
    pub fn is_leaving(&self, now: Instant) -> bool {
        self.leaving
            .is_some_and(|since| progress(since, now, LEAVE) < 1.0)
    }

    /// Whether the next frame would look different.
    pub fn moves(&self, now: Instant) -> bool {
        let runs = |since: Option<Instant>, length| {
            since.is_some_and(|since| progress(since, now, length) < 1.0)
        };
        !self.still
            && (runs(self.waking, WAKE)
                || runs(self.leaving, LEAVE)
                || runs(self.typed, TYPED)
                || runs(self.dim.map(|(_, _, since)| since), DIM)
                || runs(self.burst, BURST)
                || runs(self.snow, SNOW))
    }

    /// How much of the layer is unfolded, and where the spark is on its way there.
    /// Backwards while it leaves.
    fn unfolding(&self, now: Instant) -> Option<(f32, f32)> {
        let parts = |t: f32| ((t / 0.5).min(1.0), ((t - 0.35) / 0.65).clamp(0.0, 1.0));
        if let Some(since) = self.waking {
            let t = progress(since, now, WAKE);
            return (t < 1.0).then(|| parts(t));
        }
        let t = progress(self.leaving?, now, LEAVE);
        Some(parts(1.0 - t))
    }

    /// Sets how much the rest of the screen should step back.
    pub fn dim_to(&mut self, target: f32, now: Instant) {
        let current = self.dim_now(now);
        if self.dim.map_or(0.0, |(_, to, _)| to) != target {
            self.dim = Some((current, target, now));
        }
    }

    fn dim_now(&self, now: Instant) -> f32 {
        let Some((from, to, since)) = self.dim else {
            return 0.0;
        };
        if self.still {
            return to;
        }
        // Few steps: each one repaints the whole screen.
        let t = (progress(since, now, DIM) * 4.0).ceil() / 4.0;
        from + (to - from) * t
    }

    fn strength(&self, mood: Mood, now: Instant) -> f32 {
        let typed = self
            .typed
            .map_or(0.0, |since| 1.0 - progress(since, now, TYPED));
        match mood {
            Mood::Quiet => 0.45,
            Mood::Listening if self.still => 0.75,
            Mood::Listening => 0.66 + 0.34 * typed,
            Mood::Thinking if self.still => 0.9,
            Mood::Thinking => 0.78 + 0.22 * (self.seconds(now) * 3.4).sin(),
        }
    }

    fn seconds(&self, now: Instant) -> f32 {
        self.epoch.map_or(0.0, |epoch| {
            now.saturating_duration_since(epoch).as_secs_f32()
        })
    }

    /// Paints everything around a layer that was just drawn.
    pub fn draw(
        &mut self,
        buffer: &mut RenderBuffer,
        glow: &Glow,
        layer: Layer,
        mood: Mood,
        now: Instant,
    ) {
        let Layer { rect, before, from } = layer;
        self.epoch.get_or_insert(now);
        if rect.width == 0 {
            return;
        }
        dim(buffer, glow, rect, self.dim_now(now));
        let strength = self.strength(mood, now);
        self.edge(buffer, glow, rect, strength, mood, now);
        let unfolding = self.unfolding(now);
        let open = unfolding.map_or(1.0, |(_, open)| slow_down(open));
        halo(buffer, glow, rect, strength * open);
        if let (Some((flight, _)), Some(before)) = (unfolding, before) {
            unfold(buffer, before, glow, rect, open);
            if let Some(from) = from {
                if self.leaving.is_some() {
                    fly(buffer, glow, Tone::Ember, anchor(rect), from, 1.0 - flight);
                } else {
                    fly(buffer, glow, Tone::Ember, from, anchor(rect), flight);
                }
            }
        }
        if mood == Mood::Quiet {
            return;
        }
        if let Some(since) = self.burst {
            burst(buffer, glow, anchor(rect), progress(since, now, BURST));
        }
        if let Some(since) = self.snow {
            snow(buffer, glow, rect, now.saturating_duration_since(since));
        }
    }

    /// The bar of light on the layer's left side, and its shine on the surface.
    fn edge(
        &self,
        buffer: &mut RenderBuffer,
        glow: &Glow,
        rect: ScreenRect,
        strength: f32,
        mood: Mood,
        now: Instant,
    ) {
        let rows = rect.height.saturating_sub(2).max(1);
        // The glint runs a little past both ends, so that it seems to come and go.
        let glint = (mood == Mood::Thinking && !self.still)
            .then(|| (self.seconds(now) * 0.85).fract() * 1.5 - 0.25);
        for row in 0..rows {
            let at = (row as f32 + 0.5) / rows as f32;
            let middle = 1.0 - (at - 0.4).abs() * 1.1;
            let mut color = mix_color(glow.coal, glow.ember, (middle * strength).clamp(0.0, 1.0));
            color = mix_color(color, glow.hot, (middle * strength - 0.55).clamp(0.0, 0.5));
            let shine = glint.map_or(0.0, |glint| {
                (1.0 - (at - glint).abs() * 4.5).clamp(0.0, 1.0)
            });
            color = mix_color(color, glow.hot, shine);
            let y = rect.y + 1 + row;
            if let Some(cell) = cell(buffer, rect.x, y) {
                cell.text = "▎".into();
                cell.c = '▎';
                cell.style.fg = Some(color);
            }
            for x in 0..9.min(rect.width) {
                let near = 1.0 - x as f32 / 9.0;
                let amount = near * near * (0.13 * strength + 0.16 * shine) * middle.max(0.2);
                tint(buffer, glow, rect.x + x, y, glow.ember, amount);
            }
        }
    }
}

/// The point of the layer that the light comes from: beside its name.
pub(crate) fn anchor(rect: ScreenRect) -> (usize, usize) {
    (rect.x + 2, rect.y + 1)
}

fn cell(buffer: &mut RenderBuffer, x: usize, y: usize) -> Option<&mut super::render_buffer::Cell> {
    if x >= buffer.width {
        return None;
    }
    buffer.cells.get_mut(y * buffer.width + x)
}

/// Lays color over a cell's background. The text stays as it is.
fn tint(buffer: &mut RenderBuffer, glow: &Glow, x: usize, y: usize, color: Color, amount: f32) {
    if amount < 0.004 {
        return;
    }
    let paper = glow.paper;
    if let Some(cell) = cell(buffer, x, y) {
        let background = concrete_rgb(cell.style.bg, paper);
        cell.style.bg = Some(mix_color(background, color, amount.min(1.0)));
    }
}

/// Lets everything outside the layer step back a little.
fn dim(buffer: &mut RenderBuffer, glow: &Glow, keep: ScreenRect, amount: f32) {
    if amount <= 0.0 {
        return;
    }
    let width = buffer.width;
    let rows = buffer.height.saturating_sub(2);
    for (index, cell) in buffer.cells.iter_mut().take(rows * width).enumerate() {
        if inside(keep, index % width, index / width) || cell.text.trim().is_empty() {
            continue;
        }
        let background = concrete_rgb(cell.style.bg, glow.paper);
        if let Some(foreground) = cell.style.fg {
            let foreground = concrete_rgb(Some(foreground), background);
            cell.style.fg = Some(mix_color(foreground, background, amount));
        }
    }
}

pub(crate) fn inside(rect: ScreenRect, x: usize, y: usize) -> bool {
    (rect.x..rect.x + rect.width).contains(&x) && (rect.y..rect.y + rect.height).contains(&y)
}

/// Cells are about twice as high as wide, so distances count columns half.
fn distance(from: (f32, f32), to: (f32, f32)) -> f32 {
    ((from.0 - to.0) / 2.0).hypot(from.1 - to.1)
}

/// Light that falls on the editor around the layer, strongest beside its edge.
fn halo(buffer: &mut RenderBuffer, glow: &Glow, rect: ScreenRect, strength: f32) {
    const REACH: f32 = 3.4;
    let rows = buffer.height.saturating_sub(2);
    let (right, bottom) = (rect.x + rect.width, rect.y + rect.height);
    for y in rect.y.saturating_sub(4)..(bottom + 4).min(rows) {
        for x in rect.x.saturating_sub(8)..(right + 8).min(buffer.width) {
            // The layer's first and last row are half editor, so the light falls there too.
            if inside(rect, x, y) && y != rect.y && y + 1 != bottom {
                continue;
            }
            let nearest = (
                x.clamp(rect.x, right - 1) as f32,
                y.clamp(rect.y, bottom - 1) as f32,
            );
            let away = distance((x as f32, y as f32), nearest) / REACH;
            if away >= 1.0 {
                continue;
            }
            let along = (nearest.0 - rect.x as f32) / rect.width as f32;
            let amount = (1.0 - away).powi(2) * 0.24 * strength * (1.0 - 0.8 * along);
            tint(buffer, glow, x, y, glow.ember, amount);
        }
    }
}

/// Shows the layer only within a circle of light around its anchor.
fn unfold(
    buffer: &mut RenderBuffer,
    before: &RenderBuffer,
    glow: &Glow,
    rect: ScreenRect,
    open: f32,
) {
    let (x, y) = anchor(rect);
    let center = (x as f32, y as f32);
    let radius = open * distance((rect.width as f32, rect.height as f32), (0.0, 0.0)) + open;
    for y in rect.y..rect.y + rect.height {
        for x in rect.x..rect.x + rect.width {
            let index = y * buffer.width + x;
            let away = distance((x as f32, y as f32), center);
            if away > radius {
                if let Some(cell) = before.cells.get(index) {
                    buffer.cells[index] = cell.clone();
                }
            }
            let rim = 1.0 - (away - radius).abs() / 1.6;
            tint(
                buffer,
                glow,
                x,
                y,
                glow.hot,
                rim.max(0.0) * 0.5 * (1.0 - open * 0.6),
            );
        }
    }
}

/// A spark on its way, with a tail. It flies in a slight arc.
pub(crate) fn fly(
    buffer: &mut RenderBuffer,
    glow: &Glow,
    tone: Tone,
    from: (usize, usize),
    to: (usize, usize),
    t: f32,
) {
    if t >= 1.0 {
        return;
    }
    let (hot, warm) = glow.tone(tone);
    let point = |(x, y): (usize, usize)| (x as f32, y as f32);
    let (from, to) = (point(from), point(to));
    let far = distance(from, to);
    let top = (
        (from.0 + to.0) / 2.0,
        (from.1.min(to.1) - far * 0.12)
            .max(0.0)
            .min((from.1 + to.1) / 2.0),
    );
    let at = |t: f32| {
        let t = slow_down(t.clamp(0.0, 1.0));
        let mix =
            |a: f32, b: f32, c: f32| (1.0 - t).powi(2) * a + 2.0 * t * (1.0 - t) * b + t * t * c;
        (
            mix(from.0, top.0, to.0).round() as usize,
            mix(from.1, top.1, to.1).round() as usize,
        )
    };
    // Close samples make one streak of it, however few frames there are.
    const SAMPLES: usize = 26;
    for sample in (1..=SAMPLES).rev() {
        let age = sample as f32 / SAMPLES as f32;
        let behind = t - age * 0.34;
        if behind <= 0.0 {
            continue;
        }
        let (x, y) = at(behind);
        let heat = (1.0 - age).powi(2);
        tint(buffer, glow, x, y, warm, 0.12 + 0.4 * heat);
        speck(
            buffer,
            x,
            y,
            if age < 0.4 { "•" } else { "·" },
            mix_color(warm, hot, heat),
        );
    }
    let (x, y) = at(t);
    tint(buffer, glow, x, y, hot, 0.45);
    speck(buffer, x, y, HEAD, hot);
}

/// A dot in an empty cell. Text stays readable under the light, and so do the single
/// spaces between words.
fn speck(buffer: &mut RenderBuffer, x: usize, y: usize, text: &str, color: Color) {
    if x >= buffer.width || y >= buffer.height {
        return;
    }
    let row = y * buffer.width;
    let blank = |x: usize| {
        x >= buffer.width || [" ", "·", "•", HEAD].contains(&buffer.cells[row + x].text.as_str())
    };
    if blank(x) && (x == 0 || blank(x - 1)) && blank(x + 1) {
        let cell = &mut buffer.cells[row + x];
        cell.text = text.into();
        cell.c = text.chars().next().unwrap_or(' ');
        cell.style.fg = Some(color);
    }
}

/// Where on the screen something glows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Lit {
    /// Its rim.
    Window(ScreenRect),
    /// Rows from top to bottom.
    Rows(Vec<ScreenRect>),
}

impl Lit {
    /// Where the spark arrives, seen from a layer that it must not fly through.
    pub fn target(&self, layer: ScreenRect) -> Option<(usize, usize)> {
        let from = anchor(layer);
        match self {
            Self::Window(rect) => {
                let (right, bottom) = (rect.x + rect.width, rect.y + rect.height);
                let middle = (rect.x + rect.width / 2, rect.y + rect.height / 2);
                [
                    (rect.x, middle.1),
                    (right.saturating_sub(1), middle.1),
                    (middle.0, rect.y),
                    (middle.0, bottom.saturating_sub(1)),
                ]
                .into_iter()
                .min_by_key(|(x, y)| {
                    let away = x.abs_diff(from.0) / 2 + y.abs_diff(from.1);
                    (inside(layer, *x, *y), *y > from.1, away)
                })
            }
            Self::Rows(rows) => rows.first().map(|row| (row.x, row.y)),
        }
    }

    /// When the last of it is cold, counted from the spark's arrival.
    pub fn lasts(&self) -> Duration {
        match self {
            Self::Window(_) => COOL,
            Self::Rows(rows) => COOL + NEXT_LINE * rows.len().min(MOST_LINES) as u32,
        }
    }

    /// Paints the glow `age` after the spark arrived.
    pub fn draw(
        &self,
        buffer: &mut RenderBuffer,
        glow: &Glow,
        tone: Tone,
        age: Duration,
        keep: ScreenRect,
    ) {
        let (hot, warm) = glow.tone(tone);
        let heat = |age: Duration| {
            // Lights up fast, cools slowly.
            let rise = (age.as_secs_f32() / 0.05).min(1.0);
            let fall = 1.0 - (age.as_secs_f32() / COOL.as_secs_f32()).min(1.0);
            rise * fall * fall
        };
        match self {
            Self::Window(rect) => {
                let heat = heat(age);
                rim(
                    buffer,
                    glow,
                    *rect,
                    mix_color(warm, hot, heat * 0.6),
                    heat * 0.46,
                    keep,
                );
            }
            Self::Rows(rows) => {
                for (index, row) in rows.iter().enumerate() {
                    let start = NEXT_LINE * index.min(MOST_LINES) as u32;
                    let Some(age) = age.checked_sub(start) else {
                        break;
                    };
                    let heat = heat(age);
                    let color = mix_color(warm, hot, heat * 0.7);
                    for x in row.x..row.x + row.width {
                        if inside(keep, x, row.y) {
                            continue;
                        }
                        let along = (x - row.x) as f32 / row.width.max(1) as f32;
                        let amount = heat * 0.42 * (1.0 - 0.75 * along);
                        tint(buffer, glow, x, row.y, color, amount);
                    }
                }
            }
        }
    }
}

/// Light along the inside of a rectangle.
fn rim(
    buffer: &mut RenderBuffer,
    glow: &Glow,
    rect: ScreenRect,
    color: Color,
    strength: f32,
    keep: ScreenRect,
) {
    if strength <= 0.0 || rect.width == 0 || rect.height == 0 {
        return;
    }
    let (right, bottom) = (rect.x + rect.width - 1, rect.y + rect.height - 1);
    for y in rect.y..=bottom {
        for x in rect.x..=right {
            let sideways = (x - rect.x).min(right - x) as f32 / 2.0;
            let upright = (y - rect.y).min(bottom - y) as f32;
            let near = 1.0 - sideways.min(upright) / 2.0;
            if near > 0.0 && !inside(keep, x, y) {
                tint(buffer, glow, x, y, color, strength * near * near);
            }
        }
    }
}

/// A steady glow on what an arrow points at, with a flash when the light arrives.
pub(crate) fn point_out(
    buffer: &mut RenderBuffer,
    glow: &Glow,
    target: ScreenRect,
    arrived: f32,
    keep: ScreenRect,
) {
    let flash = 1.0 - arrived;
    let color = mix_color(glow.ember, glow.hot, flash);
    if target.width.min(target.height) > 1 {
        rim(buffer, glow, target, color, 0.2 + 0.4 * flash, keep);
        return;
    }
    for y in target.y..target.y + target.height {
        for x in target.x..target.x + target.width {
            if !inside(keep, x, y) {
                tint(buffer, glow, x, y, color, 0.22 + 0.35 * flash);
            }
        }
    }
}

/// The same pseudo-random numbers in every frame, so that specks keep their paths.
fn chance(seed: u32) -> f32 {
    let mut n = seed.wrapping_mul(0x9E37_79B9) ^ 0x5bd1_e995;
    n = (n ^ (n >> 15)).wrapping_mul(0x85eb_ca6b);
    n = (n ^ (n >> 13)).wrapping_mul(0xc2b2_ae35);
    ((n ^ (n >> 16)) & 0xffff) as f32 / 65535.0
}

/// A handful of sparks that rise and fall.
fn burst(buffer: &mut RenderBuffer, glow: &Glow, from: (usize, usize), t: f32) {
    if t >= 1.0 {
        return;
    }
    let bottom = buffer.height.saturating_sub(2) as f32;
    for spark in 0..26 {
        let (a, b, c) = (
            chance(spark * 3 + 1),
            chance(spark * 3 + 2),
            chance(spark * 3 + 3),
        );
        let life = 0.6 + 0.4 * c;
        if t > life {
            continue;
        }
        let x = from.0 as f32 + (a - 0.45) * 56.0 * slow_down(t);
        let y = from.1 as f32 - (6.0 + 9.0 * b) * t + 15.0 * t * t;
        if x < 0.0 || y < 0.0 || y >= bottom {
            continue;
        }
        let left = 1.0 - t / life;
        let color = mix_color(glow.coal, glow.hot, left);
        let shape = match (left * 3.0) as u32 {
            2.. => HEAD,
            1 => "•",
            _ => "·",
        };
        tint(
            buffer,
            glow,
            x as usize,
            y as usize,
            glow.ember,
            0.12 * left,
        );
        speck(buffer, x as usize, y as usize, shape, color);
    }
}

/// A short snowfall over the empty parts of the screen.
fn snow(buffer: &mut RenderBuffer, glow: &Glow, keep: ScreenRect, age: Duration) {
    let t = age.as_secs_f32();
    let whole = SNOW.as_secs_f32();
    if t >= whole {
        return;
    }
    let strength = (t / 0.6).min((whole - t) / 1.6).clamp(0.0, 1.0);
    let rows = buffer.height.saturating_sub(2) as f32;
    for flake in 0..(buffer.width as u32 / 3).clamp(12, 70) {
        let (a, b, c) = (
            chance(flake * 3 + 500),
            chance(flake * 3 + 501),
            chance(flake * 3 + 502),
        );
        let y = (b * rows + t * (2.2 + 3.4 * c)) % rows;
        let sway = (t * (0.7 + c) + a * 6.3).sin() * 1.8;
        let x = a * buffer.width as f32 + sway;
        if x < 0.0 || inside(keep, x as usize, y as usize) {
            continue;
        }
        let color = mix_color(glow.paper, glow.frost, strength * (0.45 + 0.55 * c));
        let shape = if c > 0.66 {
            "*"
        } else if c > 0.33 {
            "•"
        } else {
            "·"
        };
        speck(buffer, x as usize, y as usize, shape, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Style;

    const LAYER: ScreenRect = ScreenRect {
        x: 40,
        y: 12,
        width: 30,
        height: 8,
    };

    fn still_layer() -> Layer<'static> {
        Layer {
            rect: LAYER,
            before: None,
            from: None,
        }
    }

    fn page() -> RenderBuffer {
        let style = Style {
            fg: Some(Color::Rgb {
                r: 220,
                g: 220,
                b: 220,
            }),
            bg: Some(Color::Rgb {
                r: 20,
                g: 20,
                b: 24,
            }),
            ..Style::default()
        };
        let mut buffer = RenderBuffer::new(80, 24, &style);
        for y in 0..24 {
            buffer.set_text(0, y, "let words = that_stay();", &style);
        }
        buffer
    }

    fn text(buffer: &RenderBuffer) -> String {
        buffer.cells.iter().map(|cell| cell.text.as_str()).collect()
    }

    fn glow() -> Glow {
        Glow::new(&Theme::default())
    }

    #[test]
    fn light_never_replaces_text() {
        let now = Instant::now();
        for step in 0..60 {
            let mut light = Light::default();
            light.burst(now);
            light.snow(now);
            light.dim_to(0.3, now);
            let mut buffer = page();
            let at = now + Duration::from_millis(40 * step);
            light.draw(&mut buffer, &glow(), still_layer(), Mood::Thinking, at);
            for y in 0..24 {
                let row: String = buffer.cells[y * 80..y * 80 + 24]
                    .iter()
                    .map(|cell| cell.text.as_str())
                    .collect();
                assert_eq!(row, "let words = that_stay();");
            }
        }
    }

    #[test]
    fn everything_ends() {
        let now = Instant::now();
        let mut light = Light::default();
        light.wake(now);
        light.typed(now);
        light.dim_to(0.3, now);
        assert!(light.moves(now));
        assert!(!light.moves(now + Duration::from_millis(500)));
        light.leave(now);
        assert!(light.is_leaving(now));
        assert!(!light.is_leaving(now + LEAVE));
        light.burst(now);
        light.snow(now);
        assert!(!light.moves(now + SNOW));
    }

    #[test]
    fn nothing_moves_when_motion_is_reduced() {
        let now = Instant::now();
        let mut light = Light {
            still: true,
            ..Light::default()
        };
        light.wake(now);
        light.typed(now);
        light.burst(now);
        light.snow(now);
        light.dim_to(0.3, now);
        assert!(!light.moves(now));
        let frame = |at| {
            let mut light = Light {
                still: true,
                ..Light::default()
            };
            let mut buffer = page();
            light.draw(&mut buffer, &glow(), still_layer(), Mood::Thinking, at);
            buffer.cells
        };
        assert!(frame(now) == frame(now + Duration::from_millis(700)));
    }

    #[test]
    fn the_layer_unfolds_from_its_name_and_folds_back() {
        let now = Instant::now();
        let before = page();
        let mut covered = page();
        covered.fill_rect(40, 12, 30, 8, 'x', &Style::default(), &Theme::default());
        let shown = |light: &mut Light, at| {
            let mut buffer = page();
            buffer.cells.clone_from(&covered.cells);
            let layer = Layer {
                before: Some(&before),
                from: Some((3, 3)),
                ..still_layer()
            };
            let mood = Mood::Listening;
            light.draw(&mut buffer, &glow(), layer, mood, at);
            text(&buffer).matches('x').count()
        };
        let mut light = Light::default();
        light.wake(now);
        let counts: Vec<_> = [0, 150, 220, 330]
            .map(|ms| shown(&mut light, now + Duration::from_millis(ms)))
            .into();
        assert!(
            counts.windows(2).all(|pair| pair[0] <= pair[1]),
            "{counts:?}"
        );
        assert!(counts[0] <= 1, "{counts:?}");
        // One column belongs to the edge of light.
        assert!(counts[3] >= 30 * 8 - 8, "{counts:?}");
        light.leave(now);
        assert!(shown(&mut light, now) > shown(&mut light, now + Duration::from_millis(150)));
    }

    #[test]
    fn changed_lines_light_up_from_top_to_bottom() {
        let rows = (2..8).map(|y| ScreenRect {
            x: 0,
            y,
            width: 40,
            height: 1,
        });
        let lit = Lit::Rows(rows.collect());
        let glows = |ms: u64| {
            let mut buffer = page();
            let plain = page();
            let none = ScreenRect::default();
            lit.draw(
                &mut buffer,
                &glow(),
                Tone::Ember,
                Duration::from_millis(ms),
                none,
            );
            (2..8)
                .filter(|y| buffer.cells[y * 80].style.bg != plain.cells[y * 80].style.bg)
                .count()
        };
        assert!(glows(30) < glows(100));
        assert_eq!(glows(200), 6);
        assert_eq!(glows(lit.lasts().as_millis() as u64), 0);
    }
}
