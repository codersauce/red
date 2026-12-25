//! Shared marks for the drawn effects: repeatable randomness and an ordered
//! dither that turns a soft shape into square dots of solid ink.
use eframe::egui::*;

/// Seeded, so a jump looks the same at every refresh rate and in tests.
#[derive(Clone, Copy, Default)]
pub(super) struct Dice(u32);

impl Dice {
    /// A value from 0 up to, but not including, 1.
    pub fn roll(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
        (self.0 >> 8) as f32 / 16777216.
    }
    /// A value from -1 up to, but not including, 1.
    pub fn swing(&mut self) -> f32 {
        self.roll() * 2. - 1.
    }
    /// An independent sequence for something that is drawn again every frame.
    pub fn fork(&mut self) -> Self {
        self.roll();
        Self(self.0 ^ 0x9e37_79b9)
    }
}

/// Smooth one-dimensional noise from 0 to 1.
pub(super) fn noise(seed: u32, x: f32) -> f32 {
    let at = |i: i32| {
        let mut n = (i as u32).wrapping_mul(0x9e37_79b1) ^ seed.wrapping_mul(0x85eb_ca77);
        n = (n ^ (n >> 15)).wrapping_mul(0x2c1b_3c6d);
        n ^= n >> 13;
        (n >> 8) as f32 / 16777216.
    };
    let i = x.floor();
    let f = x - i;
    let i = i as i32;
    lerp(at(i)..=at(i + 1), f * f * (3. - 2. * f))
}

const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

/// Collects dots on a fixed screen lattice so neighboring shapes line up.
pub(super) struct Dots {
    mesh: Mesh,
    size: f32,
}

impl Dots {
    pub fn new(p: &Painter, cell: Vec2, area: f32) -> Self {
        let scale = p.pixels_per_point();
        // Enlarge the dots of a huge shape rather than spend the frame on it.
        let wanted = (cell.x * 0.2).max((area / 24_000.).sqrt());
        Self {
            mesh: Mesh::default(),
            size: (wanted * scale).round().max(1.) / scale,
        }
    }

    /// Visit the lattice in `area`. The shader returns coverage and a color.
    /// `span` narrows each row to the part of a slanted shape that crosses it.
    pub fn fill(
        &mut self,
        area: Rect,
        span: impl Fn(f32) -> Rangef,
        mut shade: impl FnMut(Pos2) -> (f32, Color32),
    ) {
        let d = self.size;
        if !area.is_positive() {
            return;
        }
        for row in (area.top() / d).floor() as i32..=(area.bottom() / d).floor() as i32 {
            let y = (row as f32 + 0.5) * d;
            let span = span(y);
            let left = span.min.max(area.left());
            let right = span.max.min(area.right());
            if left > right {
                continue;
            }
            for col in (left / d).floor() as i32..=(right / d).floor() as i32 {
                let (coverage, color) = shade(pos2((col as f32 + 0.5) * d, y));
                let level = BAYER[row.rem_euclid(4) as usize][col.rem_euclid(4) as usize];
                if coverage > (f32::from(level) + 0.5) / 16. {
                    let min = pos2(col as f32 * d, row as f32 * d);
                    self.mesh
                        .add_colored_rect(Rect::from_min_size(min, Vec2::splat(d)), color);
                }
            }
        }
    }

    pub fn paint(self, p: &Painter) {
        if !self.mesh.is_empty() {
            p.add(self.mesh);
        }
    }
}

pub(super) fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    a.lerp_to_gamma(b, t.clamp(0., 1.))
}

/// Fraction of the way from `a` to `b`, eased at both ends.
pub(super) fn step(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

/// A direction with a fallback for two points in the same place.
pub(super) fn direction(v: Vec2) -> Vec2 {
    if v.length_sq() > 0. {
        v.normalized()
    } else {
        Vec2::X
    }
}

/// One cross section of a strip: its middle, half its width and its two edges.
pub(super) struct Section {
    pub at: Pos2,
    pub half: Vec2,
    pub colors: [Color32; 2],
}

/// Join sections into a strip with soft edges. Unlike egui's polygon fill,
/// this also draws outlines that curve inward.
pub(super) fn strip(p: &Painter, sections: impl Iterator<Item = Section>) {
    let feather = 1. / p.pixels_per_point();
    let mut mesh = Mesh::default();
    for Section { at, half, colors } in sections {
        let soft = direction(half) * feather;
        let base = mesh.vertices.len() as u32;
        for (reach, color) in [
            (-half - soft, Color32::TRANSPARENT),
            (-half, colors[0]),
            (half, colors[1]),
            (half + soft, Color32::TRANSPARENT),
        ] {
            mesh.colored_vertex(at + reach, color);
        }
        if base > 0 {
            for n in 0..3 {
                let (a, b) = (base - 4 + n, base + n);
                mesh.add_triangle(a, a + 1, b);
                mesh.add_triangle(b, a + 1, b + 1);
            }
        }
    }
    if !mesh.is_empty() {
        p.add(mesh);
    }
}

/// Hide resting letters under the color of their cells. One mesh for all of
/// them is much cheaper than a shape for each.
pub(super) fn cover(p: &Painter, cells: impl Iterator<Item = (Rect, Color32)>) {
    let mut mesh = Mesh::default();
    for (cell, fill) in cells {
        mesh.add_colored_rect(cell, fill);
    }
    if !mesh.is_empty() {
        p.add(mesh);
    }
}
