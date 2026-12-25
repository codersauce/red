//! The visible text of the active pane. Effects cover a cell and draw its
//! letter elsewhere. The retained grid and the document stay untouched.
use crate::grid::{rgb, Grid};
use eframe::egui::*;
use red::{editor::native::Viewport, headless::LinePatch, theme::Style};
use std::ops::Range;

pub struct Page<'a> {
    pub grid: &'a Grid,
    pub lines: &'a [Option<LinePatch>],
    pub background: Color32,
    pub rows: Range<usize>,
    pub cols: Range<usize>,
    /// Absent in the settings sample, which has no editor behind it.
    pub view: Option<&'a Viewport>,
}

impl<'a> Page<'a> {
    pub fn new(
        grid: &'a Grid,
        lines: &'a [Option<LinePatch>],
        background: Color32,
        view: &'a Viewport,
    ) -> Self {
        let (x, y) = view.origin;
        Self {
            grid,
            lines,
            background,
            rows: y..y + view.size.1,
            cols: x + view.gutter.min(view.size.0)..x + view.size.0,
            view: Some(view),
        }
    }

    /// Where a letter may travel: the whole pane with its gutter, and a bit
    /// above and below so the outer rows aren't sliced.
    pub fn air(&self) -> Rect {
        let left = self.view.map_or(0, |view| view.origin.0);
        Rect::from_min_max(
            self.grid.pos(left, self.rows.start),
            self.grid.pos(self.cols.end, self.rows.end),
        )
        .expand2(vec2(0., self.grid.cell.y * 0.7))
    }

    /// Visit every letter in these rows, with its cell and that cell's fill.
    pub fn letters(
        &self,
        rows: Range<usize>,
        mut visit: impl FnMut(Rect, &'a str, &'a Style, Color32),
    ) {
        let rows = rows.start.max(self.rows.start)..rows.end.min(self.rows.end);
        for line in rows.filter_map(|row| self.lines.get(row)?.as_ref()) {
            self.grid.visit_line(line, |cols, glyph, style| {
                if cols.start >= self.cols.start && cols.end <= self.cols.end {
                    let bounds = Rect::from_min_max(
                        self.grid.pos(cols.start, line.row),
                        self.grid.pos(cols.end, line.row + 1),
                    );
                    visit(bounds, glyph, style, rgb(style.bg, self.background));
                }
            });
        }
    }
}
