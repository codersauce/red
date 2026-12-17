//! Static rows keep egui text shapes in atlas pixel coordinates. Egui
//! still computes texture coordinates against the final atlas each frame.
use super::*;
use eframe::egui::epaint::{mutex::Mutex, TextureAtlas};
use red::headless::StyledSpan;
use std::sync::Weak;

struct Ink {
    spans: Vec<StyledSpan>,
    shapes: Vec<Shape>,
}

#[derive(Default)]
pub(crate) struct RetainedInk {
    atlas: Weak<Mutex<TextureAtlas>>,
    layout: Option<(Rect, Vec2, FontId, bool)>,
    rows: Vec<Option<Ink>>,
}

impl RetainedInk {
    pub(super) fn prepare(&mut self, grid: &Grid, painter: &Painter) {
        let atlas = painter
            .ctx()
            .fonts(|fonts| Arc::downgrade(&fonts.texture_atlas()));
        let layout = (
            grid.rect,
            grid.cell,
            grid.faces.regular.clone(),
            grid.box_drawing,
        );
        // Rebuilding fonts, changing scale or exhausting the atlas replaces
        // the backing allocation. Never carry glyph positions across it.
        if self.layout.as_ref() != Some(&layout) || !self.atlas.ptr_eq(&atlas) {
            self.rows.clear();
            self.layout = Some(layout);
            self.atlas = atlas;
        }
        self.rows.resize_with(grid.size.1 as usize, || None);
    }

    pub(super) fn paint(
        &mut self,
        grid: &Grid,
        painter: &Painter,
        layer: &mut GlyphLayer<'_>,
        line: &LinePatch,
    ) {
        let Some(row) = self.rows.get_mut(line.row) else {
            return grid.paint_ink(painter, layer, line, 0.);
        };
        if let Some(ink) = row {
            if ink.spans == line.spans {
                painter.extend(ink.shapes.iter().cloned());
                return;
            }
        }
        let start = painter
            .ctx()
            .graphics(|g| g.get(painter.layer_id()).map_or(0, |p| p.next_idx().0));
        let symbols = layer.symbols.indices.len();
        grid.paint_ink(painter, layer, line, 0.);
        // Vector symbols belong to one mesh shared by all rows. Those rows
        // are drawn afresh so the mesh stays behind every neighboring glyph.
        *row = if layer.symbols.indices.len() != symbols {
            None
        } else {
            // The scene paints a row synchronously. Capture only its newly
            // appended shapes, leaving the clip rectangle to the next pass.
            painter.ctx().graphics(|g| {
                let list = g.get(painter.layer_id())?;
                Some(Ink {
                    spans: line.spans.clone(),
                    shapes: list
                        .all_entries()
                        .skip(start)
                        .map(|s| s.shape.clone())
                        .collect(),
                })
            })
        };
    }
}
