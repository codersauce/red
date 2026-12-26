mod box_drawing;
mod retained;
pub(crate) use retained::RetainedInk;
mod fonts;
#[cfg(target_os = "macos")]
mod macos_fonts;
pub use fonts::{install as fonts, installed_fonts, preview_fonts, STRONG};
#[cfg(test)]
mod tests;

use eframe::egui::{self, *};
use red::{
    color::Color,
    headless::LinePatch,
    unicode_utils::{display_width, is_printable_ascii},
};
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

pub fn rgb(color: Option<Color>, fallback: Color32) -> Color32 {
    match color {
        Some(Color::Rgb { r, g, b } | Color::Rgba { r, g, b, .. }) => Color32::from_rgb(r, g, b),
        None => fallback,
    }
}

pub struct Grid {
    pub rect: Rect,
    pub cell: Vec2,
    pub size: (u16, u16),
    pub box_drawing: bool,
    scale: f32,
    faces: fonts::Faces,
}

/// One letter drawn away from its cell.
pub struct Letter<'a> {
    pub bounds: Rect,
    pub glyph: &'a str,
    pub style: &'a red::theme::Style,
    pub opacity: f32,
    /// Clockwise radians around the center.
    pub angle: f32,
}

impl<'a> Letter<'a> {
    pub fn new(bounds: Rect, glyph: &'a str, style: &'a red::theme::Style) -> Self {
        Self {
            bounds,
            glyph,
            style,
            opacity: 1.,
            angle: 0.,
        }
    }
}

struct CachedGlyph {
    bold: bool,
    italic: bool,
    color: Color32,
    galley: Arc<Galley>,
}

struct GlyphLayer<'a> {
    symbols: Mesh,
    covered: Rect,
    ascii: &'a mut [Option<CachedGlyph>],
}

impl GlyphLayer<'_> {
    // This short-lived lookup only accelerates freshly drawn glyphs. The
    // separate row cache checks grid geometry and atlas identity on reuse.
    fn galley(
        &mut self,
        glyph: &str,
        style: &red::theme::Style,
        color: Color32,
        layout: impl FnOnce() -> Arc<Galley>,
    ) -> Arc<Galley> {
        let [byte] = glyph.as_bytes() else {
            return layout();
        };
        let Some(slot) = self.ascii.get_mut(usize::from(*byte)) else {
            return layout();
        };
        if let Some(cached) = slot {
            if cached.bold == style.bold && cached.italic == style.italic && cached.color == color {
                return cached.galley.clone();
            }
        }
        let galley = layout();
        *slot = Some(CachedGlyph {
            bold: style.bold,
            italic: style.italic,
            color,
            galley: galley.clone(),
        });
        galley
    }
}

/// Visit cells with ink, returning the whole span width for positioning
/// subsequent spans and underlines. Wide grids have long runs of padding.
fn visit_glyphs<'a>(text: &'a str, mut draw: impl FnMut(usize, usize, &'a str)) -> usize {
    if is_printable_ascii(text) {
        for (col, byte) in text.trim_ascii_end().bytes().enumerate() {
            if byte != b' ' {
                draw(col, 1, &text[col..col + 1]);
            }
        }
        return text.len();
    }
    let mut col = 0;
    for glyph in text.graphemes(true) {
        let width = display_width(glyph);
        if glyph != " " && width > 0 {
            draw(col, width, glyph);
        }
        col += width;
    }
    col
}

impl Grid {
    pub fn new(ctx: &Context, rect: Rect, size: f32) -> Self {
        Self::from_faces(ctx, rect, fonts::Faces::new(ctx, size))
    }

    pub fn preview(ctx: &Context, rect: Rect, size: f32) -> Self {
        Self::from_faces(ctx, rect, fonts::Faces::preview(ctx, size))
    }

    fn from_faces(ctx: &Context, rect: Rect, faces: fonts::Faces) -> Self {
        let font = &faces.regular;
        let scale = ctx.pixels_per_point();
        let cell = ctx.fonts(|f| {
            vec2(
                (f.glyph_width(font, 'M') * scale).ceil() / scale,
                (f.row_height(font) + 2.).ceil(),
            )
        });
        let cols = (rect.width() / cell.x).floor().clamp(1., 1024.) as u16;
        let rows = (rect.height() / cell.y)
            .floor()
            .clamp(1., (131072 / usize::from(cols)).min(512) as f32) as u16;
        let rect = Rect::from_center_size(rect.center(), cell * vec2(cols as f32, rows as f32));
        Self {
            rect,
            cell,
            size: (cols, rows),
            box_drawing: true,
            scale,
            faces,
        }
    }
    pub fn coords(&self, p: Pos2) -> (u16, u16) {
        let v = (p - self.pos(0, 0)) / self.cell;
        (
            (v.x as u16).min(self.size.0 - 1),
            (v.y as u16).min(self.size.1 - 1),
        )
    }
    pub fn pos(&self, col: usize, row: usize) -> Pos2 {
        // A column is an integral number of physical pixels. Starting at a
        // half pixel would let rounding error alternate the width of its ink.
        let origin_x = (self.rect.left() * self.scale).round() / self.scale;
        pos2(origin_x, self.rect.top()) + self.cell * vec2(col as f32, row as f32)
    }
    fn cell_rect(&self, col: usize, row: usize, width: usize, dy: f32) -> Rect {
        Rect::from_min_max(self.pos(col, row), self.pos(col + width, row + 1))
            .translate(vec2(0., dy))
    }

    /// A glyph's ink can extend past its advance, especially for fallback
    /// icons and italics. No later cell fill may erase that overhang.
    pub fn paint_lines<'a>(
        &self,
        p: &Painter,
        rows: impl Iterator<Item = (&'a LinePatch, f32)> + Clone,
    ) {
        self.paint_lines_behind(p, rows, Rect::NOTHING, None, None);
    }

    pub fn paint_lines_behind<'a>(
        &self,
        p: &Painter,
        rows: impl Iterator<Item = (&'a LinePatch, f32)> + Clone,
        covered: Rect,
        background: Option<Color32>,
        cache: Option<&mut RetainedInk>,
    ) {
        // The scene fills the base and the clipped scrolling layer first.
        // Translucent painters and previews still need every background.
        let background = background.filter(|_| p.opacity() == 1.);
        // Keep the fringe where the opaque overlay and the ink can round
        // to different physical pixels or blend across a split boundary.
        let covered = covered.shrink(2. / self.scale);
        for (line, dy) in rows.clone() {
            let mut col = 0;
            for span in &line.spans {
                let width = display_width(&span.text);
                if let Some(bg) = span.style.bg {
                    let color = rgb(Some(bg), Color32::BLACK);
                    if Some(color) != background {
                        let bounds = self.cell_rect(col, line.row, width, dy);
                        if !covered.contains_rect(bounds) {
                            p.rect_filled(bounds, 0., color);
                        }
                    }
                }
                col += width;
            }
        }
        // Insert one mesh before text. This keeps neighboring font overhangs
        // intact, including in the clipped scrolling layer.
        let slot = p.add(Shape::Noop);
        let mut layer = GlyphLayer {
            symbols: Mesh::default(),
            covered,
            ascii: &mut [const { None }; 128],
        };
        let mut cache =
            cache.filter(|_| !covered.is_positive() && p.opacity() == 1. && p.is_visible());
        if let Some(cache) = &mut cache {
            cache.prepare(self, p);
        }
        for (line, dy) in rows {
            if let Some(cache) = cache.as_deref_mut().filter(|_| dy == 0.) {
                cache.paint(self, p, &mut layer, line);
            } else {
                self.paint_ink(p, &mut layer, line, dy);
            }
        }
        if !layer.symbols.is_empty() {
            p.set(slot, layer.symbols);
        }
    }
    fn paint_ink(&self, p: &Painter, layer: &mut GlyphLayer<'_>, line: &LinePatch, dy: f32) {
        let mut col = 0;
        for span in &line.spans {
            let first = col;
            col += visit_glyphs(&span.text, |offset, width, glyph| {
                let bounds = self.cell_rect(first + offset, line.row, width, dy);
                self.draw_glyph(p, layer, bounds, glyph, &span.style, 1.);
            });
            if span.style.underline {
                let start = self.pos(first, line.row);
                p.hline(
                    start.x..=self.pos(col, line.row).x,
                    start.y + dy + self.cell.y - 1.,
                    (1., rgb(span.style.fg, Color32::LIGHT_GRAY)),
                );
            }
        }
    }
    /// Visit the letters of a line with the columns that each one fills.
    pub fn visit_line<'a>(
        &self,
        line: &'a LinePatch,
        mut visit: impl FnMut(std::ops::Range<usize>, &'a str, &'a red::theme::Style),
    ) {
        let mut col = 0;
        for span in &line.spans {
            let first = col;
            col += visit_glyphs(&span.text, |offset, width, glyph| {
                visit(first + offset..first + offset + width, glyph, &span.style);
            });
        }
    }

    /// The columns of each span and the background it asks for, blanks included.
    pub fn visit_papers(
        &self,
        line: &LinePatch,
        mut visit: impl FnMut(std::ops::Range<usize>, Option<Color>),
    ) {
        let mut col = 0;
        for span in &line.spans {
            let width = display_width(&span.text);
            visit(col..col + width, span.style.bg);
            col += width;
        }
    }

    pub fn paint_letters<'a>(&self, p: &Painter, letters: impl Iterator<Item = Letter<'a>>) {
        let slot = p.add(Shape::Noop);
        let mut layer = GlyphLayer {
            symbols: Mesh::default(),
            covered: Rect::NOTHING,
            ascii: &mut [const { None }; 128],
        };
        for letter in letters {
            let Letter {
                bounds,
                glyph,
                style,
                opacity,
                angle,
            } = letter;
            if angle == 0. && opacity == 1. {
                self.draw_glyph(p, &mut layer, bounds, glyph, style, 1.);
                continue;
            }
            // Fade the whole shape. Fading its color would lay out every
            // letter again on every frame.
            let color = rgb(style.fg, Color32::LIGHT_GRAY);
            let galley = layer.galley(glyph, style, color, || {
                p.layout_no_wrap(glyph.into(), self.faces.select(style).font.clone(), color)
            });
            let at = bounds.center() - galley.size() * 0.5;
            p.add(
                epaint::TextShape::new(at, galley, color)
                    .with_angle_and_anchor(angle, Align2::CENTER_CENTER)
                    .with_opacity_factor(opacity),
            );
        }
        if !layer.symbols.is_empty() {
            p.set(slot, layer.symbols);
        }
    }
    pub fn paint_cursor_glyph(
        &self,
        p: &Painter,
        bounds: Rect,
        g: &str,
        style: &red::theme::Style,
        opacity: f32,
    ) {
        let mut layer = GlyphLayer {
            symbols: Mesh::default(),
            covered: Rect::NOTHING,
            ascii: &mut [],
        };
        self.draw_glyph(p, &mut layer, bounds, g, style, opacity);
        if !layer.symbols.is_empty() {
            p.add(layer.symbols);
        }
    }
    fn draw_glyph(
        &self,
        p: &Painter,
        layer: &mut GlyphLayer<'_>,
        bounds: Rect,
        g: &str,
        style: &red::theme::Style,
        opacity: f32,
    ) {
        if g == " " || g.is_empty() {
            return;
        }
        let fg = rgb(style.fg, Color32::LIGHT_GRAY).gamma_multiply(opacity);
        if self.box_drawing && box_drawing::draw(&mut layer.symbols, g, bounds, self.scale, fg) {
            return;
        }
        let center = bounds.center();
        if self.missing_icon(p, center, g, fg) {
            return;
        }
        let face = self.faces.select(style);
        let galley = layer.galley(g, style, fg, || {
            if face.synthetic_italic {
                p.layout_job(egui::text::LayoutJob::single_section(
                    g.into(),
                    TextFormat {
                        font_id: face.font.clone(),
                        color: fg,
                        italics: true,
                        ..Default::default()
                    },
                ))
            } else {
                p.layout_no_wrap(g.into(), face.font.clone(), fg)
            }
        });
        let at = center - galley.size() * 0.5;
        const BOLD_OFFSET: f32 = 0.65;
        if layer.covered.is_positive() {
            let mut ink = galley.mesh_bounds.translate(at.to_vec2());
            if face.synthetic_bold {
                ink.max.x += BOLD_OFFSET;
            }
            if layer.covered.contains_rect(ink) {
                return;
            }
        }
        if face.synthetic_bold {
            p.galley(at + vec2(BOLD_OFFSET, 0.), galley.clone(), fg);
        }
        p.galley(at, galley, fg);
    }
    /// Some bundled panels request Nerd Font icons directly. Supply a
    /// single-cell vector fallback on clean installations without that font.
    fn missing_icon(&self, p: &Painter, center: Pos2, text: &str, fg: Color32) -> bool {
        let Some(ch) = text.chars().next() else {
            return false;
        };
        if !matches!(ch,'\u{e000}'..='\u{f8ff}'|'\u{f0000}'..='\u{ffffd}')
            || p.ctx().fonts(|f| f.has_glyph(&self.faces.regular, ch))
        {
            return false;
        }
        let w = self.cell.x;
        let h = self.cell.y;
        let pt = |x: f32, y: f32| center + vec2(w * x, h * y);
        let stroke = Stroke::new((w * 0.1).max(1.), fg);
        match text {
            "" | "" => {
                p.rect_filled(
                    Rect::from_min_max(pt(-0.48, -0.18), pt(0.48, 0.23)),
                    w * 0.08,
                    fg,
                );
                p.rect_filled(
                    Rect::from_min_max(pt(-0.48, -0.26), pt(-0.04, -0.1)),
                    w * 0.07,
                    fg,
                );
                if text == "" {
                    p.line_segment(
                        [pt(-0.4, -0.06), pt(0.42, -0.06)],
                        (1., Color32::from_black_alpha(120)),
                    );
                }
            }
            "" | "󰈙" | "" | "" | "" | "" | "" | "" | "" | "" | "" | "" | "" =>
            {
                p.add(Shape::closed_line(
                    vec![
                        pt(-0.38, -0.28),
                        pt(0.09, -0.28),
                        pt(0.38, -0.13),
                        pt(0.38, 0.28),
                        pt(-0.38, 0.28),
                    ],
                    stroke,
                ));
                for y in [0., 0.12] {
                    p.line_segment([pt(-0.20, y), pt(0.2, y)], stroke);
                }
            }
            _ => return false,
        }
        true
    }
    pub fn preedit(&self, p: &Painter, at: Pos2, text: &str) {
        let galley = p.layout_no_wrap(text.into(), self.faces.regular.clone(), Color32::WHITE);
        let pos = pos2(
            at.x.min(self.rect.right() - galley.size().x)
                .max(self.rect.left()),
            at.y,
        );
        p.rect_filled(
            Rect::from_min_size(pos, galley.size()),
            0.,
            Color32::DARK_GRAY,
        );
        p.galley(pos, galley, Color32::WHITE);
    }
}
