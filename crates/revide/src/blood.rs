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
    editor::native::blood::{contrast, Bleeding, Blood, Drying, Field, Moment, Pane},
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
/// Soaks white paper. It is close to the liquid, and dark paper only gets a clot.
const SOAKED: Color32 = Color32::from_rgb(198, 18, 42);
const READABLE: f32 = 4.5;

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
    /// The plain page around the text, which goes on in the margin.
    fill: Color32,
}

impl Page {
    fn new(grid: &Grid, lines: &[Option<LinePatch>], fill: Color32) -> Self {
        let (width, height) = (usize::from(grid.size.0), usize::from(grid.size.1));
        let blank = Cell {
            glyph: String::new(),
            style: Style::default(),
            background: fill,
            fill,
        };
        let mut cells = vec![blank; width * height];
        for line in lines.iter().flatten().filter(|line| line.row < height) {
            let row = &mut cells[line.row * width..(line.row + 1) * width];
            grid.visit_papers(line, |columns, paper| {
                for cell in row.iter_mut().take(columns.end).skip(columns.start) {
                    cell.background = rgb(paper, fill);
                }
            });
            grid.visit_line(line, |columns, glyph, style| {
                for cell in row.iter_mut().take(columns.end).skip(columns.start) {
                    glyph.clone_into(&mut cell.glyph);
                    cell.style = style.clone();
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
}

/// How far a corner of a cell has changed: the share of the new page, and how much
/// blood soaks it. Cells share their corners, so nothing has a hard edge.
#[derive(Clone, Copy, Default)]
struct Tide {
    new: f32,
    soaked: f32,
}

impl Tide {
    /// The old page turns red first. The new one comes up under the red.
    fn after(since: f32, returning: bool) -> Self {
        if since < 0. {
            return Self::default();
        }
        let since = if returning { since / 0.45 } else { since };
        Self {
            new: smooth(0.12, 0.45, since),
            soaked: smooth(0., 0.12, since) * (1. - smooth(0.35, 1., since)),
        }
    }

    fn paper(self, old: Color32, new: Color32) -> Color32 {
        let white = old.intensity().max(new.intensity());
        let blood = CLOT.lerp_to_gamma(SOAKED, white * 0.9);
        old.lerp_to_gamma(new, self.new)
            .lerp_to_gamma(blood, self.soaked * (0.7 + 0.3 * white))
    }

    fn is_over(self) -> bool {
        self.new >= 1. && self.soaked <= 0.
    }
}

fn smooth(low: f32, high: f32, value: f32) -> f32 {
    let t = ((value - low) / (high - low)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

fn color([r, g, b, _]: [u8; 4]) -> Color {
    Color::Rgb { r, g, b }
}

struct Motion {
    blood: Blood,
    field: Field,
    solid: Vec<bool>,
    size: (usize, usize),
    /// The page in the old theme. It stays until blood reaches it.
    before: Option<Page>,
    /// One for each corner of a cell. Empty without an old page.
    tide: Vec<Tide>,
    /// The new page, only its colors.
    papers: Vec<Color32>,
    /// Moments stay in the pane that they happened in.
    pane: Option<Pane>,
}

impl Motion {
    fn new(
        blood: Blood,
        calm: bool,
        size: (usize, usize),
        before: Option<Page>,
        pane: Option<Pane>,
    ) -> Self {
        Self {
            blood: if calm {
                blood.calm_with_round_drops()
            } else {
                blood
            },
            field: Field::new(size.0, size.1),
            solid: Vec::new(),
            size,
            before,
            tide: Vec::new(),
            papers: Vec::new(),
            pane,
        }
    }
}

pub struct Bleed {
    /// Whether the user chose the calm look.
    pub calm: bool,
    motion: Option<Motion>,
    epoch: Instant,
}

impl Default for Bleed {
    fn default() -> Self {
        Self {
            calm: false,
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
        for event in events {
            // A second `:blood` can come before the first spill is over.
            let page = |running: Option<&Motion>| {
                let running = running.filter(|motion| !motion.blood.is_over(at));
                Some(Page::new(grid, lines, fill).under(running))
            };
            let blood = match event {
                Bleeding::Spill(wound) => Blood::spill(width, height, wound, at),
                Bleeding::Visit(wound) => Blood::visit(width, height, wound, at),
                Bleeding::Drain(wound) => {
                    Blood::drain(width, height, &solid(grid, lines), wound, at)
                }
                Bleeding::Moment { moment, pane } => {
                    let running = self.motion.take().filter(|motion| {
                        motion.size == size
                            && !motion.blood.is_over(at)
                            && motion.pane.is_none_or(|running| running == pane)
                    });
                    let mut running = running.unwrap_or_else(|| {
                        let floor = pane.1 + pane.3;
                        let blood = Blood::moments(width, height, floor, at);
                        Motion::new(blood, self.calm, size, None, Some(pane))
                    });
                    // A spill is already the bigger event.
                    if running.blood.takes_moments() {
                        running.blood.add(moment, at);
                    }
                    self.motion = Some(running);
                    continue;
                }
            };
            let before = page(self.motion.as_ref());
            // Nobody asked for a visit, so it is always calm.
            let calm = self.calm || blood.is_visit();
            self.motion = Some(Motion::new(blood, calm, size, before, None));
        }
    }

    pub fn paint(
        &mut self,
        p: &Painter,
        grid: &Grid,
        lines: &[Option<LinePatch>],
        fill: Color32,
        format: Option<TextureFormat>,
        now: f64,
    ) {
        let at = self.at(now);
        let size = (usize::from(grid.size.0), usize::from(grid.size.1));
        if let Some(motion) = &mut self.motion {
            if motion.size == size && motion.blood.turns_back() {
                let blood = motion.blood.way_back(&solid(grid, lines), at);
                let page = Page::new(grid, lines, fill);
                *motion = Motion::new(blood, true, size, Some(page), None);
            }
        }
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
        motion.rise();
        motion.paint_page(p, grid, lines, fill);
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

/// The ink that belongs to a letter, or the one that is easiest to read on all of
/// `papers`. Letters that are faint on their plain page may stay as faint.
fn readable(own: Color, plain: Color32, papers: &[Color32]) -> Color {
    let worst = |ink| {
        papers
            .iter()
            .map(|paper| contrast(ink, color(paper.to_array())))
            .fold(f32::INFINITY, f32::min)
    };
    if papers.iter().all(|paper| *paper == plain) {
        return own;
    }
    let enough = contrast(own, color(plain.to_array())).min(READABLE);
    let (good, dark, light) = (worst(own), worst(EDGE), worst(CREAM));
    if good >= enough * 0.95 || good >= dark.max(light) {
        own
    } else if dark > light {
        EDGE
    } else {
        CREAM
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

    fn rise(&mut self) {
        if self.before.is_none() {
            return;
        }
        let (width, height) = self.size;
        let returning = self.blood.returns();
        self.tide.clear();
        for row in 0..=height {
            for column in 0..=width {
                let (mut sum, mut count) = (Tide::default(), 0.);
                for row in row.saturating_sub(1)..(row + 1).min(height) {
                    for column in column.saturating_sub(1)..(column + 1).min(width) {
                        let since = self.blood.since(row * width + column);
                        let tide = Tide::after(since, returning);
                        sum.new += tide.new;
                        sum.soaked += tide.soaked;
                        count += 1.;
                    }
                }
                self.tide.push(Tide {
                    new: sum.new / count,
                    soaked: sum.soaked / count,
                });
            }
        }
    }

    /// The upper left, upper right, lower left and lower right corner.
    fn corners(&self, column: usize, row: usize) -> [Tide; 4] {
        let above = row * (self.size.0 + 1) + column;
        let below = above + self.size.0 + 1;
        [above, above + 1, below, below + 1].map(|corner| self.tide[corner])
    }

    /// Everything that is not the new page yet, from the old one over red to the new one.
    /// The margin around the grid changes together with the cells beside it.
    fn paint_page(&mut self, p: &Painter, grid: &Grid, lines: &[Option<LinePatch>], fill: Color32) {
        let Some(before) = &self.before else {
            return;
        };
        let (width, height) = self.size;
        self.papers.clear();
        self.papers.resize(width * height, fill);
        for line in lines.iter().flatten().filter(|line| line.row < height) {
            let row = &mut self.papers[line.row * width..(line.row + 1) * width];
            grid.visit_papers(line, |columns, paper| {
                let columns = columns.start.min(width)..columns.end.min(width);
                row[columns].fill(rgb(paper, fill));
            });
        }
        let mut page = Mesh::default();
        let mut quad = |area: Rect, corners: [Tide; 4], old, new| {
            if !area.is_positive() || corners.iter().all(|tide| tide.is_over()) {
                return;
            }
            let first = page.vertices.len() as u32;
            let places = [
                area.left_top(),
                area.right_top(),
                area.left_bottom(),
                area.right_bottom(),
            ];
            for (place, tide) in places.into_iter().zip(corners) {
                page.colored_vertex(place, tide.paper(old, new));
            }
            page.add_triangle(first, first + 1, first + 2);
            page.add_triangle(first + 1, first + 2, first + 3);
        };
        let (window, text) = (p.clip_rect(), cells(grid, 0..width, 0..height));
        for row in 0..height {
            for column in 0..width {
                let area = cells(grid, column..column + 1, row..row + 1);
                let [a, b, c, d] = self.corners(column, row);
                let index = row * width + column;
                let cell = &before.cells[index];
                quad(area, [a, b, c, d], cell.background, self.papers[index]);

                let mut margin = |area, corners| quad(area, corners, cell.fill, fill);
                let mut beside = area;
                if column == 0 {
                    beside.min.x = window.min.x;
                    beside.max.x = text.min.x;
                    margin(beside, [a, a, c, c]);
                }
                let left = if column == 0 {
                    window.min.x
                } else {
                    area.min.x
                };
                if column + 1 == width {
                    beside.min.x = text.max.x;
                    beside.max.x = window.max.x;
                    margin(beside, [b, b, d, d]);
                }
                let right = if column + 1 == width {
                    window.max.x
                } else {
                    area.max.x
                };
                if row == 0 {
                    let above = Rect::from_x_y_ranges(left..=right, window.min.y..=text.min.y);
                    margin(above, [a, b, a, b]);
                }
                if row + 1 == height {
                    let below = Rect::from_x_y_ranges(left..=right, text.max.y..=window.max.y);
                    margin(below, [c, d, c, d]);
                }
            }
        }
        if !page.is_empty() {
            p.add(page);
        }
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

    /// How much a cell needs its word on top of the liquid, from 0 to 1.
    fn cover(&self, column: usize, row: usize) -> f32 {
        let (x, y) = (column as isize * 2, row as isize * 2);
        let share = |surface: fn(&Field, isize, isize) -> f32, touched: f32, wet: f32| {
            let amount = [(0, 0), (1, 0), (0, 1), (1, 1)]
                .map(|(dx, dy)| surface(&self.field, x + dx, y + dy))
                .into_iter()
                .fold(0., f32::max);
            ((amount - touched) / (wet - touched)).clamp(0., 1.)
        };
        if self.blood.drying().is_none() {
            return share(Field::at, 0.25, 0.45);
        }
        // Liquid that only touches a cell is far from the middle of its samples. Slow blood
        // is still there when its drops are gone.
        share(Field::at, 0.03, 0.09).max(share(Field::slow, Drying::GONE, 0.23))
    }

    /// Blood never hides a word. Words that it touches are drawn again on top, and so
    /// are words that still have their old colors.
    fn paint_words(&self, p: &Painter, grid: &Grid, lines: &[Option<LinePatch>]) {
        let mut words = Vec::new();
        let mut paint = |columns: Range<usize>, row: usize, glyph, style: &Style| {
            let index = row * self.size.0 + columns.start;
            // `None` where the letter is on the new page already.
            let changing = self.before.as_ref().and_then(|page| {
                let corners = self.corners(columns.start, row);
                (!corners.iter().all(|tide| tide.is_over())).then_some((page, corners))
            });
            let calm = self.blood.drying().is_some();
            let cover = self.cover(columns.start, row);
            let bounds = cells(grid, columns, row..row + 1);
            let mut add = |bounds, color, opacity| {
                let style = Style {
                    fg: Some(color),
                    bg: None,
                    ..style.clone()
                };
                words.push((bounds, glyph, style, opacity));
            };
            let light = |paper: &Color32| paper.intensity() > 0.35;
            let mut bright = calm && self.papers.get(index).is_some_and(light);
            if let Some((page, corners)) = changing {
                let old = corners.iter().map(|tide| tide.new).sum::<f32>() < 2.;
                let (own, plain) = if old {
                    (page.style(index, glyph), page.cells[index].background)
                } else {
                    (style, self.papers[index])
                };
                let papers = corners
                    .map(|tide| tide.paper(page.cells[index].background, self.papers[index]));
                bright |= papers.iter().any(light);
                if cover < 1. {
                    let own = color(rgb(own.fg, Color32::LIGHT_GRAY).to_array());
                    add(bounds, readable(own, plain, &papers), 1.);
                }
            }
            if cover > 0. {
                // The dark edge separates the word from bright reflections, and from
                // white paper where a drop covers only a part of the letter.
                let edges = [(0.8, 0.8), (-0.8, -0.8), (0.8, -0.8), (-0.8, 0.8)];
                for (x, y) in edges.into_iter().take(if bright { 4 } else { 1 }) {
                    add(bounds.translate(vec2(x, y)), EDGE, 0.8 * cover);
                }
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
