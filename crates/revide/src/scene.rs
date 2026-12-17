//! Paint transient desktop layers over the authoritative retained frame.
pub(crate) mod pacing;

use crate::grid::Grid;
use eframe::egui::*;
use red::{
    editor::native::{Presentation, Viewport},
    headless::LinePatch,
};
use std::collections::HashMap;

#[derive(Default)]
pub struct Scene {
    current: Option<Presentation>,
    images: HashMap<u64, TextureHandle>,
    scroll: Option<Scroll>,
    runs: crate::accessibility::Runs,
    ink: crate::grid::RetainedInk,
    viewport_moved: bool,
}

struct Scroll {
    started: f64,
    distance: f32,
    leaving: Vec<LinePatch>,
}

/// On normalized 8-bit surfaces egui and the render-pass clear both write
/// gamma-encoded bytes. Other formats keep the explicit background fill.
pub(super) fn clear_color(bg: Color32, format: wgpu::TextureFormat) -> Option<[f32; 4]> {
    use wgpu::TextureFormat::{Bgra8Unorm, Rgba8Unorm};
    (bg.is_opaque() && matches!(format, Bgra8Unorm | Rgba8Unorm))
        .then(|| bg.to_normalized_gamma_f32())
}

/// The scrolling pane fills its own background. Keep a two-pixel overlap
/// for antialiasing and use disjoint clips so split edges keep the original
/// rounding even at fractional scale.
pub(super) fn paint_background(p: &Painter, bg: Color32, covered: Rect) {
    let area = p.clip_rect();
    let inside = covered.shrink(2. / p.pixels_per_point()).intersect(area);
    if !inside.is_positive() || p.opacity() != 1. {
        p.rect_filled(area, 0., bg);
        return;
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

    pub(crate) fn continues_scroll(&self, next: &Presentation) -> bool {
        fn document(scene: &Presentation) -> Option<&Viewport> {
            let viewport = scene.viewport.as_ref()?;
            let caret = scene.caret.as_ref()?;
            let focused = caret.navigation == Some((viewport.window, viewport.buffer));
            (focused && caret.mode == red::editing::Mode::Normal).then_some(viewport)
        }

        let (Some(scroll), Some(current)) = (&self.scroll, &self.current) else {
            return false;
        };
        let (Some(old), Some(new)) = (document(current), document(next)) else {
            return false;
        };
        current.grid_size == next.grid_size
            && movement(old, new).is_some_and(|rows| {
                rows.signum() as f32 == scroll.distance.signum()
                    && rows.unsigned_abs() <= new.size.1 / 2
            })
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
        surface: Option<wgpu::TextureFormat>,
    ) -> Option<[f32; 4]> {
        let offset = self.scroll.as_ref().map_or(0., |scroll| {
            let elapsed = p.ctx().input(|i| (i.time - scroll.started).max(0.) as f32);
            scroll.distance * g.cell.y * (-elapsed * 32.).exp()
        });
        // Draw the resting grid on the final pass, without a trailing wake.
        if offset.abs() < 0.5 {
            self.scroll = None;
        }
        let bg = crate::grid::rgb(
            self.current.as_ref().and_then(|s| s.background),
            Color32::from_rgb(24, 24, 24),
        );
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
        let clear = surface
            .filter(|_| p.opacity() == 1.)
            .and_then(|format| clear_color(bg, format));
        if clear.is_none() {
            paint_background(p, bg, covered);
        }
        g.paint_lines_behind(
            p,
            lines.iter().flatten().map(|line| (line, 0.)),
            covered,
            Some(bg),
            (!std::mem::take(&mut self.viewport_moved)).then_some(&mut self.ink),
        );
        let Some(scene) = &self.current else {
            return clear;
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
    use wgpu::TextureFormat::*;
    let color = Color32::from_rgb(23, 47, 89);
    for format in [Bgra8Unorm, Rgba8Unorm] {
        assert_eq!(
            clear_color(color, format),
            Some(color.to_normalized_gamma_f32())
        );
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
    paint_background(&painter, Color32::BLACK, pane);
    painter.set_opacity(0.5);
    paint_background(&painter, Color32::BLACK, pane);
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

#[cfg(test)]
pub(crate) fn document_at(buffer: red::buffer::BufferId, first: usize) -> Presentation {
    use red::{editor::native::Caret, window::WindowId};

    Presentation {
        viewport: Some(Viewport {
            window: WindowId(1),
            buffer,
            revision: 0,
            origin: (2, 1),
            size: (7, 5),
            anchors: (first..first + 5).map(|line| (line, 0)).collect(),
        }),
        grid_size: (11, 7),
        caret: Some(Caret {
            position: (3, 2),
            text: " ".into(),
            style: Default::default(),
            shape: Default::default(),
            mode: red::editing::Mode::Normal,
            cell_style: None,
            navigation: Some((WindowId(1), buffer)),
        }),
        selection: None,
        focus_label: String::new(),
        title: String::new(),
        wheel_lines: 3,
        background: Some(red::color::Color::Rgb { r: 8, g: 10, b: 12 }),
        images: vec![],
    }
}

#[test]
fn only_continuing_normal_navigation_can_share_a_scroll_deadline() {
    let buffer = red::buffer::Buffer::new(None, String::new()).id();
    let mut scene = Scene::default();
    let ctx = Context::default();
    scene.update(&ctx, document_at(buffer, 4), &[], false);
    scene.update(&ctx, document_at(buffer, 3), &[], true);
    let mut next = document_at(buffer, 2);
    assert!(scene.continues_scroll(&next));
    assert!(!scene.continues_scroll(&document_at(buffer, 3)));
    assert!(!scene.continues_scroll(&document_at(buffer, 4)));
    next.viewport.as_mut().unwrap().revision += 1;
    assert!(!scene.continues_scroll(&next));
    next = document_at(buffer, 2);
    next.caret.as_mut().unwrap().mode = red::editing::Mode::Insert;
    assert!(!scene.continues_scroll(&next));
    next = document_at(buffer, 2);
    next.caret.as_mut().unwrap().navigation = None;
    assert!(!scene.continues_scroll(&next));
    scene.settle();
    assert!(!scene.continues_scroll(&document_at(buffer, 2)));
}

#[test]
fn scrolling_omits_covered_text_but_keeps_adjacent_panes_and_chrome() {
    use red::{buffer::Buffer, headless::StyledSpan, theme::Style};

    let buffer = Buffer::new(None, String::new()).id();
    let presentation = |first| document_at(buffer, first);
    let bg = presentation(0).background.unwrap();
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
