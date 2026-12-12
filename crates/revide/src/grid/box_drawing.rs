//! Geometry for terminal artwork. Work in physical pixels until vertices
//! enter the mesh. Adjacent cells share an edge even at fractional DPI.
use eframe::egui::{pos2, Color32, Mesh, Pos2, Rect};

/// Append to the layer's mesh. Return false for ordinary text, including
/// multi-codepoint graphemes that happen to begin with a drawing character.
pub(super) fn draw(mesh: &mut Mesh, glyph: &str, bounds: Rect, scale: f32, color: Color32) -> bool {
    if glyph.len() != 3 {
        return false;
    }
    let Some(ch @ ('\u{2500}'..='\u{259f}' | '\u{e0b0}'..='\u{e0b3}')) = glyph.chars().next()
    else {
        return false;
    };
    let min = (bounds.min.to_vec2() * scale).round();
    let size = (bounds.max.to_vec2() * scale).round() - min;
    if size.x <= 0. || size.y <= 0. {
        return true;
    }
    let mut cell = Cell {
        mesh,
        origin: min.to_pos2(),
        scale,
        w: size.x,
        h: size.y,
        stroke: (size.x / 8.).round().max(1.),
        color,
    };
    match ch {
        '▀'..='▟' => cell.block(ch),
        '╭'..='╰' => cell.rounded(ch),
        '╱'..='╳' => cell.diagonals(ch),
        '╌'..='╏' => cell.dashes(ch, 2),
        '┄'..='┇' => cell.dashes(ch, 3),
        '┈'..='┋' => cell.dashes(ch, 4),
        '\u{e0b0}'..='\u{e0b3}' => cell.powerline(ch),
        _ => cell.junction(arms(ch)),
    }
    true
}

struct Cell<'a> {
    mesh: &'a mut Mesh,
    origin: Pos2,
    scale: f32,
    w: f32,
    h: f32,
    stroke: f32,
    color: Color32,
}

impl Cell<'_> {
    fn point(&self, x: f32, y: f32) -> Pos2 {
        pos2(
            (self.origin.x + x) / self.scale,
            (self.origin.y + y) / self.scale,
        )
    }
    fn fill(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
        if x1 > x0 && y1 > y0 {
            self.mesh.add_colored_rect(
                Rect::from_min_max(self.point(x0, y0), self.point(x1, y1)),
                self.color,
            );
        }
    }
    fn polygon(&mut self, points: &[(f32, f32)]) {
        let start = self.mesh.vertices.len() as u32;
        for &(x, y) in points {
            self.mesh.colored_vertex(self.point(x, y), self.color);
        }
        for i in 2..points.len() as u32 {
            self.mesh.add_triangle(start, start + i - 1, start + i);
        }
    }

    fn block(&mut self, ch: char) {
        let (w, h) = (self.w, self.h);
        let x = (w / 2.).round();
        let y = (h / 2.).round();
        match ch {
            '▀' => self.fill(0., 0., w, y),
            '▁'..='█' => {
                let top = (h * (('█' as u32 - ch as u32) as f32) / 8.)
                    .round()
                    .min(h - 1.);
                self.fill(0., top, w, h);
            }
            '▉'..='▏' => {
                let right = (w * (('▐' as u32 - ch as u32) as f32) / 8.).round().max(1.);
                self.fill(0., 0., right, h);
            }
            '▐' => self.fill(x, 0., w, h),
            '░'..='▓' => {
                // Blend against the background already painted for this span.
                self.color = self
                    .color
                    .gamma_multiply((ch as u32 - '░' as u32 + 1) as f32 / 4.);
                self.fill(0., 0., w, h);
            }
            '▔' => self.fill(0., 0., w, (h / 8.).round().max(1.)),
            '▕' => self.fill(w - (w / 8.).round().max(1.), 0., w, h),
            '▖'..='▟' => {
                // Bits from low to high: upper left, upper right, lower left, lower right.
                let mask = [4, 8, 1, 13, 9, 7, 11, 2, 6, 14][ch as usize - '▖' as usize];
                if mask & 1 != 0 {
                    self.fill(0., 0., x, y);
                }
                if mask & 2 != 0 {
                    self.fill(x, 0., w, y);
                }
                if mask & 4 != 0 {
                    self.fill(0., y, x, h);
                }
                if mask & 8 != 0 {
                    self.fill(x, y, w, h);
                }
            }
            _ => unreachable!(),
        }
    }

    fn dashes(&mut self, ch: char, count: usize) {
        // Every Unicode dash group orders light/heavy horizontal before vertical.
        let vertical = ch as u32 & 2 != 0;
        let thick = self.stroke * (1 + (ch as u32 & 1)) as f32;
        let (length, across) = if vertical {
            (self.h, self.w)
        } else {
            (self.w, self.h)
        };
        let top = ((across - thick) / 2.).round();
        let step = length / count as f32;
        let gap = (step * 0.25).round().max(1.);
        for i in 0..count {
            let a = (i as f32 * step).round();
            let b = (((i + 1) as f32 * step).round() - gap)
                .max(a + 1.)
                .min(length);
            if vertical {
                self.fill(top, a, top + thick, b);
            } else {
                self.fill(a, top, b, top + thick);
            }
        }
    }

    fn junction(&mut self, [left, right, up, down]: [u8; 4]) {
        if left.max(right) == 3 && up.max(down) == 3 {
            self.double_junction([left > 0, right > 0], [up > 0, down > 0]);
            return;
        }
        self.axis(false, [left, right], [up, down]);
        self.axis(true, [up, down], [left, right]);
    }

    /// Draw the negative and positive arms around a common center. At corners
    /// extend through the other arm, but stop at the near rail of a double tee.
    fn axis(&mut self, vertical: bool, along: [u8; 2], across: [u8; 2]) {
        let (length, breadth) = if vertical {
            (self.h, self.w)
        } else {
            (self.w, self.h)
        };
        let other = across[0].max(across[1]);
        let middle = (length / 2.).round();
        for (side, weight) in along.into_iter().enumerate() {
            if weight == 0 {
                continue;
            }
            let mut end = middle;
            if along[1 - side] == 0 && other != 0 {
                let cross_width = self.stroke * other as f32;
                let low = ((length - cross_width) / 2.).round();
                let high = low + cross_width;
                let tee = across[0] != 0 && across[1] != 0;
                end = match (side, tee, other) {
                    (0, true, 3) => low + self.stroke,
                    (_, true, 3) => high - self.stroke,
                    (_, true, _) => middle,
                    (0, false, _) => high,
                    _ => low,
                };
            }
            let (a, b) = if side == 0 { (0., end) } else { (end, length) };
            let width = self.stroke * weight as f32;
            let low = ((breadth - width) / 2.).round();
            let mut strip = |start, stop| {
                if vertical {
                    self.fill(start, a, stop, b);
                } else {
                    self.fill(a, start, b, stop);
                }
            };
            if weight == 3 {
                let t = width / 3.;
                strip(low, low + t);
                strip(low + 2. * t, low + width);
            } else {
                strip(low, low + width);
            }
        }
    }

    fn double_junction(&mut self, x_arms: [bool; 2], y_arms: [bool; 2]) {
        let (w, h, t) = (self.w, self.h, self.stroke);
        let left = ((w - 3. * t) / 2.).round();
        let top = ((h - 3. * t) / 2.).round();
        // Each connected quadrant gets an inner corner. A corner also
        // needs an outer bend, and a tee has a straight outside rail.
        for (i, x) in [left, left + 2. * t].into_iter().enumerate() {
            if !x_arms[i] && y_arms == [true, true] {
                self.fill(x, 0., x + t, h);
            }
            for (j, y) in [top, top + 2. * t].into_iter().enumerate() {
                if x_arms[i] != y_arms[j] {
                    continue;
                }
                let inner = x_arms[i];
                if (i == 0) == inner {
                    self.fill(0., y, x + t, y + t);
                } else {
                    self.fill(x, y, w, y + t);
                }
                if (j == 0) == inner {
                    self.fill(x, 0., x + t, y + t);
                } else {
                    self.fill(x, y, x + t, h);
                }
            }
        }
        for (j, y) in [top, top + 2. * t].into_iter().enumerate() {
            if !y_arms[j] && x_arms == [true, true] {
                self.fill(0., y, w, y + t);
            }
        }
    }

    fn rounded(&mut self, ch: char) {
        let (w, h, t) = (self.w, self.h, self.stroke);
        let x = ((w - t) / 2.).round();
        let y = ((h - t) / 2.).round();
        let right = matches!(ch, '╭' | '╰');
        let down = matches!(ch, '╭' | '╮');
        let dx = if right { 1. } else { -1. };
        let dy = if down { 1. } else { -1. };
        let radius = x.min(w - x - t).min(y).min(h - y - t).max(0.) + 0.5 * t;
        let cx = x + t / 2. + dx * radius;
        let cy = y + t / 2. + dy * radius;
        if right {
            self.fill(cx, y, w, y + t);
        } else {
            self.fill(0., y, cx, y + t);
        }
        if down {
            self.fill(x, cy, x + t, h);
        } else {
            self.fill(x, 0., x + t, cy);
        }
        let edge = |angle: f32, r: f32| {
            let (sin, cos) = angle.sin_cos();
            (cx - dx * sin * r, cy - dy * cos * r)
        };
        let (outer, inner) = (radius + t / 2., radius - t / 2.);
        let steps = radius.ceil().max(4.);
        for i in 0..steps as usize {
            let a = std::f32::consts::FRAC_PI_2 * i as f32 / steps;
            let b = std::f32::consts::FRAC_PI_2 * (i + 1) as f32 / steps;
            self.polygon(&[
                edge(a, outer),
                edge(b, outer),
                edge(b, inner),
                edge(a, inner),
            ]);
        }
    }

    fn diagonals(&mut self, ch: char) {
        let (w, h) = (self.w, self.h);
        let d = self.stroke * w.hypot(h) * 0.5;
        let (dx, dy) = (d / h, d / w);
        for forward in [false, true] {
            if forward && ch == '╲' || !forward && ch == '╱' {
                continue;
            }
            let points = [
                (0., 0.),
                (dx, 0.),
                (w, h - dy),
                (w, h),
                (w - dx, h),
                (0., dy),
            ];
            self.polygon(&points.map(|(x, y)| if forward { (w - x, y) } else { (x, y) }));
        }
    }

    fn powerline(&mut self, ch: char) {
        let (w, h, t) = (self.w, self.h, self.stroke);
        let right = matches!(ch, '\u{e0b0}' | '\u{e0b1}');
        let point = |x: f32, y: f32| if right { (x, y) } else { (w - x, y) };
        if matches!(ch, '\u{e0b0}' | '\u{e0b2}') {
            self.polygon(&[point(0., 0.), point(w, h / 2.), point(0., h)]);
        } else {
            for y in [0., h] {
                self.polygon(&[
                    point(0., y),
                    point(t, y),
                    point(w, h / 2.),
                    point(w - t, h / 2.),
                ]);
            }
        }
    }
}

/// Left, right, up, down. 0 = absent, 1 = light, 2 = heavy, 3 = double.
/// These are the connection weights from each Unicode Box Drawings name.
#[rustfmt::skip]
fn arms(ch:char)->[u8;4]{
    match ch {
        '─' => [1,1,0,0], '━' => [2,2,0,0], '│' => [0,0,1,1], '┃' => [0,0,2,2],
        '┌' => [0,1,0,1], '┍' => [0,2,0,1], '┎' => [0,1,0,2], '┏' => [0,2,0,2],
        '┐' => [1,0,0,1], '┑' => [2,0,0,1], '┒' => [1,0,0,2], '┓' => [2,0,0,2],
        '└' => [0,1,1,0], '┕' => [0,2,1,0], '┖' => [0,1,2,0], '┗' => [0,2,2,0],
        '┘' => [1,0,1,0], '┙' => [2,0,1,0], '┚' => [1,0,2,0], '┛' => [2,0,2,0],
        '├' => [0,1,1,1], '┝' => [0,2,1,1], '┞' => [0,1,2,1], '┟' => [0,1,1,2],
        '┠' => [0,1,2,2], '┡' => [0,2,2,1], '┢' => [0,2,1,2], '┣' => [0,2,2,2],
        '┤' => [1,0,1,1], '┥' => [2,0,1,1], '┦' => [1,0,2,1], '┧' => [1,0,1,2],
        '┨' => [1,0,2,2], '┩' => [2,0,2,1], '┪' => [2,0,1,2], '┫' => [2,0,2,2],
        '┬' => [1,1,0,1], '┭' => [2,1,0,1], '┮' => [1,2,0,1], '┯' => [2,2,0,1],
        '┰' => [1,1,0,2], '┱' => [2,1,0,2], '┲' => [1,2,0,2], '┳' => [2,2,0,2],
        '┴' => [1,1,1,0], '┵' => [2,1,1,0], '┶' => [1,2,1,0], '┷' => [2,2,1,0],
        '┸' => [1,1,2,0], '┹' => [2,1,2,0], '┺' => [1,2,2,0], '┻' => [2,2,2,0],
        '┼' => [1,1,1,1], '┽' => [2,1,1,1], '┾' => [1,2,1,1], '┿' => [2,2,1,1],
        '╀' => [1,1,2,1], '╁' => [1,1,1,2], '╂' => [1,1,2,2], '╃' => [2,1,2,1],
        '╄' => [1,2,2,1], '╅' => [2,1,1,2], '╆' => [1,2,1,2], '╇' => [2,2,2,1],
        '╈' => [2,2,1,2], '╉' => [2,1,2,2], '╊' => [1,2,2,2], '╋' => [2,2,2,2],
        '═' => [3,3,0,0], '║' => [0,0,3,3], '╒' => [0,3,0,1], '╓' => [0,1,0,3],
        '╔' => [0,3,0,3], '╕' => [3,0,0,1], '╖' => [1,0,0,3], '╗' => [3,0,0,3],
        '╘' => [0,3,1,0], '╙' => [0,1,3,0], '╚' => [0,3,3,0], '╛' => [3,0,1,0],
        '╜' => [1,0,3,0], '╝' => [3,0,3,0], '╞' => [0,3,1,1], '╟' => [0,1,3,3],
        '╠' => [0,3,3,3], '╡' => [3,0,1,1], '╢' => [1,0,3,3], '╣' => [3,0,3,3],
        '╤' => [3,3,0,1], '╥' => [1,1,0,3], '╦' => [3,3,0,3], '╧' => [3,3,1,0],
        '╨' => [1,1,3,0], '╩' => [3,3,3,0], '╪' => [3,3,1,1], '╫' => [1,1,3,3],
        '╬' => [3,3,3,3], '╴' => [1,0,0,0], '╵' => [0,0,1,0], '╶' => [0,1,0,0],
        '╷' => [0,0,0,1], '╸' => [2,0,0,0], '╹' => [0,0,2,0], '╺' => [0,2,0,0],
        '╻' => [0,0,0,2], '╼' => [1,2,0,0], '╽' => [0,0,1,2], '╾' => [2,1,0,0],
        '╿' => [0,0,2,1],
        _=>unreachable!(),
    }
}
