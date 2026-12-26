//! Paint transient desktop layers over the authoritative retained frame.
pub(crate) mod pacing;

use crate::grid::Grid;
use eframe::egui::*;
use red::{
    editor::native::{Presentation, Viewport},
    headless::LinePatch,
};
use std::collections::HashMap;
use wgpu::TextureFormat;

#[derive(Default)]
pub struct Scene {
    current: Option<Presentation>,
    images: HashMap<u64, TextureHandle>,
    scroll: Option<Scroll>,
    runs: crate::accessibility::Runs,
    ink: crate::grid::RetainedInk,
    viewport_moved: bool,
    /// The caller draws something behind the pictures, and then the pictures.
    pub images_later: bool,
}

struct Scroll {
    started: f64,
    distance: f32,
    leaving: Vec<LinePatch>,
}

/// Return the render-pass clear color, or paint the background here.
pub(super) fn paint_background(
    p: &Painter,
    bg: Color32,
    covered: Rect,
    surface: Option<TextureFormat>,
) -> Option<[f32; 4]> {
    use TextureFormat::{Bgra8Unorm, Rgba8Unorm};
    // On these surfaces egui and the clear both write gamma-encoded bytes.
    if matches!(surface, Some(Bgra8Unorm | Rgba8Unorm)) && p.opacity() == 1. && bg.is_opaque() {
        return Some(bg.to_normalized_gamma_f32());
    }

    // The scrolling pane paints its own background. Overlap by two pixels
    // for antialiasing and keep the outer clips disjoint at fractional scales.
    let area = p.clip_rect();
    let inside = covered.shrink(2. / p.pixels_per_point()).intersect(area);
    if !inside.is_positive() || p.opacity() != 1. {
        p.rect_filled(area, 0., bg);
        return None;
    }
    let (top, rest) = area.split_top_bottom_at_y(inside.top());
    let (middle, bottom) = rest.split_top_bottom_at_y(inside.bottom());
    let (left, rest) = middle.split_left_right_at_x(inside.left());
    let (_, right) = rest.split_left_right_at_x(inside.right());
    for clip in [top, bottom, left, right] {
        if clip.is_positive() {
            p.with_clip_rect(clip).rect_filled(area, 0., bg);
        }
    }
    None
}

fn displacement(old: &[(usize, usize)], new: &[(usize, usize)]) -> Option<isize> {
    let (&a, &b) = (old.first()?, new.first()?);
    let (early, late, sign) = if a <= b {
        (old, new, 1)
    } else {
        (new, old, -1)
    };
    let start = early.iter().position(|k| *k == late[0])?;
    let overlap = (early.len() - start).min(late.len());
    (overlap >= 2 && early[start..start + overlap] == late[..overlap])
        .then_some(sign * start as isize)
}
fn movement(old: &Viewport, new: &Viewport) -> Option<isize> {
    if old.window != new.window
        || old.buffer != new.buffer
        || old.revision != new.revision
        || old.origin != new.origin
        || old.size != new.size
    {
        return None;
    }
    displacement(&old.anchors, &new.anchors)
}
impl Scene {
    pub fn update(
        &mut self,
        ctx: &Context,
        next: Presentation,
        lines: &[Option<LinePatch>],
        animate: bool,
    ) {
        if self
            .current
            .as_ref()
            .is_none_or(|old| old.title != next.title)
        {
            ctx.send_viewport_cmd(ViewportCommand::Title(next.title.clone()));
        }
        let pair = self
            .current
            .as_ref()
            .and_then(|p| p.viewport.as_ref())
            .zip(next.viewport.as_ref());
        // Even with animation disabled, a scroll replaces most rows.
        // Avoid copying the whole grid just to discard it on the next step.
        self.viewport_moved = pair.is_some_and(|(a, b)| a.anchors.first() != b.anchors.first());
        let delta = pair.and_then(|(a, b)| movement(a, b));
        match (delta, &next.viewport) {
            (Some(0), _) if animate => {}
            (Some(d), Some(v)) if animate && d.unsigned_abs() <= v.size.1 / 2 => {
                let top = v.origin.1;
                let end = top + v.size.1;
                let exiting = if d > 0 {
                    top..top + d.unsigned_abs()
                } else {
                    end - d.unsigned_abs()..end
                };
                let leaving = exiting.filter_map(|i| lines.get(i)?.clone()).collect();
                self.scroll = Some(Scroll {
                    // Keep the initial step after idle, then sample by elapsed
                    // time. egui's stable_dt is fixed on scheduled repaints.
                    started: ctx.input(|i| i.time - f64::from(i.stable_dt.clamp(0., 0.033))),
                    distance: d as f32,
                    leaving,
                });
            }
            _ => self.scroll = None,
        }
        self.images
            .retain(|key, _| next.images.iter().any(|i| i.signature == *key));
        for image in &next.images {
            let (size, pixels) = image.rgba();
            if size.iter().all(|s| *s <= ctx.input(|i| i.max_texture_side)) {
                self.images.entry(image.signature).or_insert_with(|| {
                    ctx.load_texture(
                        "markdown",
                        ColorImage::from_rgba_unmultiplied(size, pixels),
                        TextureOptions::LINEAR,
                    )
                });
            }
        }
        self.current = Some(next);
    }

    pub fn caret(&self) -> Option<&red::editor::native::Caret> {
        self.current.as_ref()?.caret.as_ref()
    }
    pub fn viewport(&self) -> Option<&Viewport> {
        self.current.as_ref()?.viewport.as_ref()
    }
    /// The active pane's text at rest. A scrolling pane has no fixed cells.
    pub fn page<'a>(
        &'a self,
        grid: &'a Grid,
        lines: &'a [Option<LinePatch>],
    ) -> Option<crate::effects::Page<'a>> {
        if self.scroll.is_some() {
            return None;
        }
        let view = self.viewport()?;
        Some(crate::effects::Page::new(grid, lines, self.fill(), view))
    }
    pub fn fill(&self) -> Color32 {
        crate::grid::rgb(
            self.current.as_ref().and_then(|s| s.background),
            Color32::from_rgb(24, 24, 24),
        )
    }
    pub fn paint_images(&self, p: &Painter, g: &Grid) {
        let bg = self.fill();
        let Some(scene) = &self.current else {
            return;
        };
        for image in &scene.images {
            let pos = g.pos(image.origin.0.into(), image.origin.1.into());
            let size = g.cell * vec2(image.size.0.into(), image.size.1.into());
            let destination = Rect::from_min_size(pos, size);
            let Some(texture) = self.images.get(&image.signature) else {
                p.with_clip_rect(destination).text(
                    pos,
                    Align2::LEFT_TOP,
                    "[image too large for device]",
                    FontId::monospace(g.cell.y * 0.7),
                    if bg.intensity() < 0.5 {
                        Color32::LIGHT_GRAY
                    } else {
                        Color32::DARK_GRAY
                    },
                );
                continue;
            };
            let [x, y, u, v] = image.uv;
            p.image(
                texture.id(),
                destination,
                Rect::from_min_max(pos2(x, y), pos2(u, v)),
                Color32::WHITE,
            );
        }
    }
    pub fn settle(&mut self) {
        self.scroll = None;
    }
    /// Pass a surface format only when this scene owns the entire canvas.
    /// The caller must use the returned color to clear the render target.
    pub fn paint(
        &mut self,
        p: &Painter,
        g: &Grid,
        lines: &[Option<LinePatch>],
        surface: Option<TextureFormat>,
    ) -> Option<[f32; 4]> {
        let offset = self.scroll.as_ref().map_or(0., |scroll| {
            let elapsed = p.ctx().input(|i| (i.time - scroll.started).max(0.) as f32);
            scroll.distance * g.cell.y * (-elapsed * 32.).exp()
        });
        // Draw the resting grid on the final pass, without a trailing wake.
        if offset.abs() < 0.5 {
            self.scroll = None;
        }
        let bg = self.fill();
        let scrolling = self.scroll.as_ref().zip(
            self.current
                .as_ref()
                .and_then(|scene| scene.viewport.as_ref()),
        );
        let covered = scrolling.as_ref().map_or(Rect::NOTHING, |(_, v)| {
            Rect::from_min_size(
                g.pos(v.origin.0, v.origin.1),
                g.cell * vec2(v.size.0 as f32, v.size.1 as f32),
            )
        });
        let clear = paint_background(p, bg, covered, surface);
        g.paint_lines_behind(
            p,
            lines.iter().flatten().map(|line| (line, 0.)),
            covered,
            Some(bg),
            (!std::mem::take(&mut self.viewport_moved)).then_some(&mut self.ink),
        );
        if !self.images_later {
            self.paint_images(p, g);
        }
        if let Some((scroll, v)) = scrolling {
            let top = v.origin.1;
            let layer = p.with_clip_rect(covered);
            layer.rect_filled(covered, 0., bg);
            let leaving = scroll
                .leaving
                .iter()
                .map(|line| (line, offset - scroll.distance * g.cell.y));
            let entering = lines
                .iter()
                .skip(top)
                .take(v.size.1)
                .flatten()
                .map(|line| (line, offset));
            g.paint_lines_behind(
                &layer,
                leaving.chain(entering),
                Rect::NOTHING,
                Some(bg),
                None,
            );
            pacing::animate(p.ctx());
        }
        clear
    }
    pub fn accessibility(&mut self, ctx: &Context, grid: &Grid, lines: &[Option<LinePatch>]) {
        if let Some(scene) = &self.current {
            crate::accessibility::update(ctx, grid, lines, scene, &mut self.runs);
        }
    }
}
#[test]
fn only_opaque_gamma_encoded_backgrounds_can_replace_the_clear() {
    use TextureFormat::*;
    let ctx = Context::default();
    let clear_color = |color, format| {
        ctx.begin_pass(Default::default());
        let p = ctx.layer_painter(LayerId::background());
        let clear = paint_background(&p, color, Rect::NOTHING, Some(format));
        assert_eq!(ctx.end_pass().shapes.len(), usize::from(clear.is_none()));
        clear
    };
    let color = Color32::from_rgb(23, 47, 89);
    let gamma = color.to_normalized_gamma_f32();
    for format in [Bgra8Unorm, Rgba8Unorm] {
        assert_eq!(clear_color(color, format), Some(gamma));
        assert_eq!(clear_color(Color32::TRANSPARENT, format), None);
    }
    for format in [Bgra8UnormSrgb, Rgba8UnormSrgb, Rgba16Float] {
        assert_eq!(clear_color(color, format), None);
    }
}

#[test]
fn only_opaque_scrolling_layers_can_cover_the_background() {
    let ctx = Context::default();
    ctx.begin_pass(Default::default());
    let mut painter = ctx.layer_painter(LayerId::background());
    let clip = Rect::from_min_max(pos2(10., 20.), pos2(110., 120.));
    painter.set_clip_rect(clip);
    let pane = Rect::from_min_max(Pos2::ZERO, pos2(150., 100.));
    paint_background(&painter, Color32::BLACK, pane, None);
    painter.set_opacity(0.5);
    let surface = Some(TextureFormat::Bgra8Unorm);
    let clear = paint_background(&painter, Color32::BLACK, pane, surface);
    assert_eq!(clear, None);
    let shapes = ctx.end_pass().shapes;
    assert_eq!(shapes.len(), 2);
    assert_eq!(
        shapes[0].clip_rect,
        Rect::from_min_max(pos2(10., 98.), clip.max)
    );
    assert_eq!(shapes[1].clip_rect, clip);
}

#[test]
fn only_animate_contiguous_source_rows() {
    let rows = [(4, 0), (4, 70), (5, 0), (6, 0)];
    assert_eq!(displacement(&rows[..3], &rows[1..]), Some(1));
    assert_eq!(displacement(&rows[1..], &rows[..3]), Some(-1));
    assert_eq!(displacement(&rows, &[(4, 70), (5, 15)]), None);
    assert_eq!(displacement(&rows, &[(8, 0)]), None);
}

#[test]
fn scrolling_omits_covered_text_but_keeps_adjacent_panes_and_chrome() {
    use red::{buffer::Buffer, color::Color, headless::StyledSpan, theme::Style, window::WindowId};

    let buffer = Buffer::new(None, String::new()).id();
    let bg = Color::Rgb { r: 8, g: 10, b: 12 };
    let presentation = |first: usize| Presentation {
        viewport: Some(Viewport {
            window: WindowId(1),
            buffer,
            revision: 0,
            origin: (2, 1),
            size: (7, 5),
            gutter: 0,
            anchors: (first..first + 5).map(|line| (line, 0)).collect(),
        }),
        grid_size: (11, 7),
        caret: None,
        selection: None,
        focus_label: String::new(),
        title: String::new(),
        wheel_lines: 3,
        background: Some(bg),
        images: vec![],
        bleeds_in: None,
        calm_blood: false,
    };
    let lines = ["H", "", "", "L    M    R", "", "", "S"]
        .into_iter()
        .enumerate()
        .map(|(row, text)| {
            Some(LinePatch {
                row,
                text: text.into(),
                spans: vec![StyledSpan {
                    text: text.into(),
                    style: Style {
                        bg: Some(bg),
                        ..Default::default()
                    },
                }],
            })
        })
        .collect::<Vec<_>>();
    for (from, to) in [(0, 1), (1, 0), (0, 0)] {
        let ctx = Context::default();
        ctx.begin_pass(Default::default());
        let grid = Grid::new(&ctx, Rect::from_min_size(Pos2::ZERO, vec2(300., 200.)), 16.);
        let mut scene = Scene::default();
        scene.update(&ctx, presentation(from), &lines, false);
        // The first title command requests an unrelated extra pass.
        let _ = ctx.end_pass();
        ctx.begin_pass(Default::default());
        scene.update(&ctx, presentation(to), &lines, true);
        let painter = ctx.layer_painter(LayerId::background());
        scene.paint(&painter, &grid, &lines, None);
        let mut base = String::new();
        let mut moving = 0;
        let mut fills = 0;
        for shape in ctx.end_pass().shapes {
            if matches!(shape.shape, Shape::Rect(_)) {
                fills += 1;
            }
            if let Shape::Text(text) = shape.shape {
                if shape.clip_rect == painter.clip_rect() {
                    base.push_str(text.galley.text());
                } else if text.galley.text() == "M" {
                    assert_eq!(
                        shape.clip_rect,
                        Rect::from_min_max(grid.pos(2, 1), grid.pos(9, 6))
                    );
                    moving += 1;
                }
            }
        }
        assert_eq!(base, if from == to { "HLMRS" } else { "HLRS" });
        assert_eq!(moving, usize::from(from != to));
        assert_eq!(fills, if moving == 0 { 1 } else { 5 });
        // A late scheduled wake should immediately show the static editor,
        // even when predicted_dt still says only 1/60 s has passed.
        ctx.begin_pass(RawInput {
            time: Some(1.),
            ..Default::default()
        });
        scene.paint(&painter, &grid, &lines, None);
        let rest = ctx.end_pass();
        assert!(scene.scroll.is_none());
        assert!(rest
            .shapes
            .iter()
            .all(|s| s.clip_rect == painter.clip_rect()));
        assert_eq!(
            rest.viewport_output[&ViewportId::ROOT].repaint_delay,
            std::time::Duration::MAX
        );
    }
}
