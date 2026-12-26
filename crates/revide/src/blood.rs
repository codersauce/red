//! Blood mode in a window. The editor decides what bleeds, and its simulation moves
//! the drops. This only paints them, as a liquid instead of characters.
mod liquid;

use crate::{
    grid::{rgb, Grid, Letter},
    scene::pacing,
};
use eframe::egui::*;
use red::{
    color::Color,
    editor::native::blood::{Bleeding, Blood, Field, Moment, Pane},
    headless::LinePatch,
    theme::Style,
};
use std::{
    ops::Range,
    time::{Duration, Instant},
};
use wgpu::TextureFormat;

const CLOT: Color32 = Color32::from_rgb(92, 8, 22);
const RED: Color = Color::Rgb {
    r: 255,
    g: 66,
    b: 88,
};
/// Words under blood. It keeps enough contrast to every shade of the liquid.
const CREAM: Color = Color::Rgb {
    r: 255,
    g: 243,
    b: 236,
};

const EDGE: Color = Color::Rgb { r: 40, g: 0, b: 8 };

/// The colors of a page. Its text always comes from the editor, so it is never old.
struct Page {
    cells: Vec<Cell>,
    plain: Style,
}

#[derive(Clone)]
struct Cell {
    glyph: String,
    style: Style,
    background: Color32,
}

impl Page {
    fn new(grid: &Grid, lines: &[Option<LinePatch>], fill: Color32) -> Self {
        let (width, height) = (usize::from(grid.size.0), usize::from(grid.size.1));
        let blank = Cell {
            glyph: String::new(),
            style: Style::default(),
            background: fill,
        };
        let mut cells = vec![blank; width * height];
        for line in lines.iter().flatten().filter(|line| line.row < height) {
            grid.visit_line(line, |columns, glyph, style| {
                for column in columns.start..columns.end.min(width) {
                    cells[line.row * width + column] = Cell {
                        glyph: glyph.to_owned(),
                        style: style.clone(),
                        background: rgb(style.bg, fill),
                    };
                }
            });
        }
        let gray = if fill.intensity() > 0.5 { 40 } else { 211 };
        let plain = Style {
            fg: Some(Color::Rgb {
                r: gray,
                g: gray,
                b: gray,
            }),
            ..Style::default()
        };
        Self { cells, plain }
    }

    /// Keeps what `running` still shows of an even older page.
    fn under(mut self, running: Option<&Motion>) -> Self {
        let running = running.filter(|motion| motion.cells() == self.cells.len());
        if let Some((motion, older)) = running.and_then(|m| Some((m, m.before.as_ref()?))) {
            for (index, cell) in self.cells.iter_mut().enumerate() {
                if motion.blood.since(index) < 0. {
                    cell.clone_from(&older.cells[index]);
                }
            }
        }
        self
    }

    /// Text that changed since then has no old colors of its own.
    fn style(&self, cell: usize, glyph: &str) -> &Style {
        match self.cells.get(cell) {
            Some(old) if old.glyph == glyph && old.style.fg.is_some() => &old.style,
            _ => &self.plain,
        }
    }

    fn background(&self, cell: usize) -> Color32 {
        self.cells[cell].background
    }
}

struct Motion {
    blood: Blood,
    field: Field,
    solid: Vec<bool>,
    size: (usize, usize),
    /// The page in the old theme. It stays until blood reaches it.
    before: Option<Page>,
    /// Moments stay in the pane that they happened in.
    pane: Option<Pane>,
}

pub struct Bleed {
    motion: Option<Motion>,
    epoch: Instant,
}

impl Default for Bleed {
    fn default() -> Self {
        Self {
            motion: None,
            epoch: Instant::now(),
        }
    }
}

fn cells(grid: &Grid, columns: Range<usize>, rows: Range<usize>) -> Rect {
    Rect::from_min_max(
        grid.pos(columns.start, rows.start),
        grid.pos(columns.end, rows.end),
    )
}

impl Bleed {
    pub fn clear(&mut self) {
        self.motion = None;
    }

    /// Whether deleted text bleeds, so that no other effect has to show it.
    pub fn takes_cut(events: &[Bleeding]) -> bool {
        events.iter().any(|event| {
            matches!(
                event,
                Bleeding::Moment {
                    moment: Moment::Cut(_),
                    ..
                }
            )
        })
    }

    /// Ends moments when their pane has moved or is covered. A spill goes on.
    pub fn stay_in(&mut self, pane: Option<Pane>) {
        self.motion
            .take_if(|motion| motion.pane.is_some() && motion.pane != pane);
    }

    pub fn is_moving(&self) -> bool {
        self.motion.is_some()
    }

    fn at(&self, now: f64) -> Instant {
        self.epoch + Duration::from_secs_f64(now.max(0.))
    }

    /// Call this while `lines` still shows the page from before the event.
    pub fn start(
        &mut self,
        events: Vec<Bleeding>,
        grid: &Grid,
        lines: &[Option<LinePatch>],
        fill: Color32,
        now: f64,
    ) {
        let at = self.at(now);
        let size = (usize::from(grid.size.0), usize::from(grid.size.1));
        let (width, height) = size;
        let motion = |blood, before, pane| Motion {
            blood,
            field: Field::new(width, height),
            solid: Vec::new(),
            size,
            before,
            pane,
        };
        for event in events {
            // A second `:blood` can come before the first spill is over.
            let page = |running: Option<&Motion>| {
                let running = running.filter(|motion| !motion.blood.is_over(at));
                Some(Page::new(grid, lines, fill).under(running))
            };
            match event {
                Bleeding::Spill(wound) => {
                    let blood = Blood::spill(width, height, wound, at);
                    self.motion = Some(motion(blood, page(self.motion.as_ref()), None));
                }
                Bleeding::Drain(wound) => {
                    let blood = Blood::drain(width, height, &solid(grid, lines), wound, at);
                    self.motion = Some(motion(blood, page(self.motion.as_ref()), None));
                }
                Bleeding::Moment { moment, pane } => {
                    let running = self.motion.take().filter(|motion| {
                        motion.size == size
                            && !motion.blood.is_over(at)
                            && motion.pane.is_none_or(|running| running == pane)
                    });
                    let mut running = running.unwrap_or_else(|| {
                        let floor = pane.1 + pane.3;
                        motion(Blood::moments(width, height, floor, at), None, Some(pane))
                    });
                    // A spill is already the bigger event.
                    if running.blood.takes_moments() {
                        running.blood.add(moment, at);
                    }
                    self.motion = Some(running);
                }
            }
        }
    }

    pub fn paint(
        &mut self,
        p: &Painter,
        grid: &Grid,
        lines: &[Option<LinePatch>],
        format: Option<TextureFormat>,
        now: f64,
    ) {
        let at = self.at(now);
        let size = (usize::from(grid.size.0), usize::from(grid.size.1));
        let Some(motion) = self
            .motion
            .as_mut()
            .filter(|motion| motion.size == size && !motion.blood.is_over(at))
        else {
            self.motion = None;
            return;
        };
        motion.solid = solid(grid, lines);
        motion.blood.advance(&motion.solid, at, &mut motion.field);
        motion.paint_page(p, grid);
        let area = motion.pane.map_or(p.clip_rect(), |(x, y, width, height)| {
            cells(grid, x..x + width, y..y + height).intersect(p.clip_rect())
        });
        let pane = p.with_clip_rect(area);
        motion.paint_letters(&pane, grid);
        if let Some(format) = format {
            pane.add(liquid::shape(&motion.blood, grid, pane.clip_rect(), format));
        }
        motion.paint_words(&pane, grid, lines);
        pacing::animate(p.ctx());
    }
}

/// Marks cells that hold part of a letter.
fn solid(grid: &Grid, lines: &[Option<LinePatch>]) -> Vec<bool> {
    let (width, height) = (usize::from(grid.size.0), usize::from(grid.size.1));
    let mut solid = vec![false; width * height];
    for line in lines.iter().flatten().filter(|line| line.row < height) {
        grid.visit_line(line, |columns, glyph, _| {
            if !glyph.trim().is_empty() {
                let row = line.row * width;
                solid[row + columns.start.min(width)..row + columns.end.min(width)].fill(true);
            }
        });
    }
    solid
}

impl Motion {
    fn cells(&self) -> usize {
        self.size.0 * self.size.1
    }

    fn is_dry(&self, column: usize, row: usize) -> bool {
        self.before.is_some() && self.blood.since(row * self.size.0 + column) < 0.
    }

    /// The old paper where blood has not been yet, and a stain where it just arrived.
    fn paint_page(&self, p: &Painter, grid: &Grid) {
        let Some(before) = &self.before else {
            return;
        };
        let (width, height) = self.size;
        let mut dry = Mesh::default();
        for row in 0..height {
            let mut column = 0;
            while column < width {
                let index = row * width + column;
                if !self.is_dry(column, row) {
                    column += 1;
                    continue;
                }
                let color = before.background(index);
                let same = (column..width)
                    .take_while(|c| {
                        self.is_dry(*c, row) && before.background(row * width + c) == color
                    })
                    .count();
                dry.add_colored_rect(cells(grid, column..column + same, row..row + 1), color);
                column += same;
            }
        }
        if !dry.is_empty() {
            p.add(dry);
        }
        let mut stains = Mesh::default();
        for row in 0..=height {
            for column in 0..=width {
                let color = CLOT.gamma_multiply(0.7 * self.stain(column, row));
                stains.colored_vertex(grid.pos(column, row), color);
            }
        }
        for row in 0..height {
            for column in 0..width {
                if self.stain_in(column, row) > 0. {
                    let corner = (row * (width + 1) + column) as u32;
                    let below = corner + width as u32 + 1;
                    stains.add_triangle(corner, corner + 1, below);
                    stains.add_triangle(corner + 1, below, below + 1);
                }
            }
        }
        if !stains.indices.is_empty() {
            p.add(stains);
        }
    }

    /// How fresh the stain is at the upper left corner of a cell, from 0 to 1.
    fn stain(&self, column: usize, row: usize) -> f32 {
        if self.before.is_none() {
            return 0.;
        }
        let (width, height) = self.size;
        let heat = |column: usize, row: usize| {
            if column >= width || row >= height {
                return 0.;
            }
            let since = self.blood.since(row * width + column);
            if since < 0. {
                0.
            } else {
                1. - (since / 0.8).min(1.)
            }
        };
        let (left, above) = (column.wrapping_sub(1), row.wrapping_sub(1));
        (heat(column, row) + heat(left, row) + heat(column, above) + heat(left, above)) / 4.
    }

    fn stain_in(&self, column: usize, row: usize) -> f32 {
        [(0, 0), (1, 0), (0, 1), (1, 1)]
            .into_iter()
            .map(|(dx, dy)| self.stain(column + dx, row + dy))
            .fold(0., f32::max)
    }

    /// Cut letters tumble behind the page and keep away from the words.
    fn paint_letters(&self, p: &Painter, grid: &Grid) {
        let (width, height) = self.size;
        let clock = self.blood.clock();
        let style = Style {
            fg: Some(RED),
            ..Style::default()
        };
        let letters = self.blood.letters().iter().filter_map(|letter| {
            let (column, row) = (letter.x.floor(), (letter.y / 2.).floor());
            if column < 0. || row < 0. || row as usize >= height {
                return None;
            }
            let (column, row) = (column as usize, row as usize);
            // A tumbling letter reaches into the rows beside its own.
            let near = |row: usize| {
                let line = &self.solid[row * width..(row + 1) * width];
                line[column.saturating_sub(2).min(width)..(column + 3).min(width)].contains(&true)
            };
            if (row..(row + 2).min(height)).any(near) {
                return None;
            }
            let center = grid.pos(0, 0) + grid.cell * vec2(letter.x, letter.y / 2.);
            let age = letter.age(clock);
            Some(Letter {
                bounds: Rect::from_center_size(center, grid.cell),
                glyph: &letter.glyph,
                style: &style,
                opacity: 1. - ((age - 0.55) / 0.45).clamp(0., 1.),
                angle: 1.6 * age * (letter.x * 7.3).sin(),
            })
        });
        grid.paint_letters(p, letters);
    }

    /// Blood never hides a word. Words that it touches are drawn again on top, and so
    /// are words that still have their old colors.
    fn paint_words(&self, p: &Painter, grid: &Grid, lines: &[Option<LinePatch>]) {
        let mut words = Vec::new();
        let mut paint = |columns: Range<usize>, row: usize, glyph, style: &Style| {
            let dry = self
                .before
                .as_ref()
                .filter(|_| self.is_dry(columns.start, row));
            let style = dry.map_or(style, |page| {
                page.style(row * self.size.0 + columns.start, glyph)
            });
            let (x, y) = (columns.start as isize * 2, row as isize * 2);
            let amount = [(0, 0), (1, 0), (0, 1), (1, 1)]
                .map(|(dx, dy)| self.field.at(x + dx, y + dy))
                .into_iter()
                .fold(0., f32::max);
            let cover = ((amount - 0.25) / 0.2).clamp(0., 1.);
            let stain = self.stain_in(columns.start, row);
            let bounds = cells(grid, columns, row..row + 1);
            let mut add = |bounds, color, opacity| {
                let style = Style {
                    fg: Some(color),
                    bg: None,
                    ..style.clone()
                };
                words.push((bounds, glyph, style, opacity));
            };
            if (dry.is_some() || stain > 0.02) && cover < 1. {
                let ink = rgb(style.fg, Color32::LIGHT_GRAY);
                let [r, g, b, _] = ink.lerp_to_gamma(rgb(Some(CREAM), ink), stain).to_array();
                add(bounds, Color::Rgb { r, g, b }, 1.);
            }
            if cover > 0. {
                // The dark edge separates the word from bright reflections.
                add(bounds.translate(vec2(0.8, 0.8)), EDGE, 0.8 * cover);
                add(bounds, CREAM, cover);
            }
        };
        let (width, height) = self.size;
        for line in lines.iter().flatten().filter(|line| line.row < height) {
            grid.visit_line(line, |columns, glyph, style| {
                if !glyph.trim().is_empty() && columns.end <= width {
                    paint(columns, line.row, glyph, style);
                }
            });
        }
        grid.paint_letters(
            p,
            words.iter().map(|(bounds, glyph, style, opacity)| Letter {
                opacity: *opacity,
                ..Letter::new(*bounds, glyph, style)
            }),
        );
    }
}

#[cfg(test)]
mod tests;
