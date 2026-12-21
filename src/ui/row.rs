//! The selectable row shared by pickers, menus, and list panels.
//!
//! [`RowStyles`] resolves one row's highlight, marker, and secondary text from the theme.
//! Callers keep their own columns and only decide where the row starts.

use crate::{
    theme::{SelectionForegroundPriority, Style, SurfacePalette, Theme},
    ui::RenderBuffer,
    unicode_utils::truncate_display_width,
};

/// Marks the selected row.
pub(crate) const SELECTION_MARKER: &str = "›";
/// Starts a filter or search query, so it never looks like a selected row.
pub(crate) const QUERY_MARKER: &str = "/";
/// Columns before a row's text: the marker and one space.
pub(crate) const ROW_PREFIX_WIDTH: usize = 2;

pub(crate) struct RowStyles {
    /// Primary text and the row's background.
    pub text: Style,
    /// Secondary text, such as metadata or a description.
    pub detail: Style,
    marker: Option<Style>,
}

impl RowStyles {
    /// Resolves a row drawn over `base`, the surface's own item style.
    pub fn new(theme: &Theme, base: &Style, selected: bool) -> Self {
        let muted = &theme.ui_style.muted;
        if !selected {
            return Self {
                text: base.clone(),
                detail: Style {
                    bg: base.bg,
                    ..muted.clone()
                },
                marker: None,
            };
        }
        let selection = &theme.ui_style.picker_selected_item;
        let color = |key: &str| theme.colors.get(key).copied();
        let text = theme.selected_style(
            base,
            &Style {
                fg: color("peekViewResult.selectionForeground").or(selection.fg),
                bg: color("peekViewResult.selectionBackground").or(selection.bg),
                ..selection.clone()
            },
            SelectionForegroundPriority::Selection,
        );
        let over_selection = |role: &Style| {
            theme.ensure_text_contrast(&Style {
                fg: role.fg.or(text.fg),
                bg: text.bg,
                bold: text.bold || role.bold,
                italic: text.italic || role.italic,
                underline: text.underline || role.underline,
            })
        };
        Self {
            detail: over_selection(muted),
            marker: Some(over_selection(&theme.ui_style.picker_prompt)),
            text,
        }
    }

    /// Fills one line of the row without a marker, for a row's continuation lines.
    pub fn fill(&self, buffer: &mut RenderBuffer, x: usize, y: usize, width: usize) {
        buffer.fill_ascii_spaces(x, y, width, &self.text);
    }

    /// Fills the row's first line and marks it when selected.
    pub fn paint(&self, buffer: &mut RenderBuffer, x: usize, y: usize, width: usize) {
        self.fill(buffer, x, y, width);
        if let Some(marker) = self.marker.as_ref().filter(|_| width > 0) {
            buffer.set_text(x, y, SELECTION_MARKER, marker);
        }
    }
}

/// Text shown where a list has no rows: nothing to show, still loading, or failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Placeholder<'a> {
    Info(&'a str),
    Error(&'a str),
}

impl Placeholder<'_> {
    /// Paints the message on the list's first line, in the column where row text starts.
    pub fn paint(
        self,
        buffer: &mut RenderBuffer,
        theme: &Theme,
        base: &Style,
        x: usize,
        y: usize,
        width: usize,
    ) {
        let palette = SurfacePalette::new(theme, base);
        let (text, style) = match self {
            Self::Info(text) => (text, &palette.muted),
            Self::Error(text) => (text, &palette.error),
        };
        buffer.set_text(
            x + ROW_PREFIX_WIDTH,
            y,
            &truncate_display_width(text, width.saturating_sub(ROW_PREFIX_WIDTH)),
            style,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::contrast_ratio;

    #[test]
    fn selected_rows_are_marked_filled_and_legible_in_every_sample_theme() {
        for (name, theme) in crate::ui::surface_tests::themes() {
            let base = &theme.ui_style.dialog;
            let selected = RowStyles::new(&theme, base, true);
            let plain = RowStyles::new(&theme, base, false);
            let mut buffer = RenderBuffer::new(10, 2, &theme.style);
            selected.paint(&mut buffer, 1, 0, 8);
            plain.paint(&mut buffer, 1, 1, 8);

            assert_eq!(buffer.cells[1].text, SELECTION_MARKER, "{name}");
            assert_eq!(buffer.cells[11].c, ' ', "{name}");
            assert!(
                buffer.cells[1..9]
                    .iter()
                    .all(|cell| cell.style.bg == selected.text.bg),
                "{name}"
            );
            assert_ne!(selected.text.bg, plain.text.bg, "{name}");
            for style in [&selected.text, &selected.detail] {
                let ratio = contrast_ratio(style.fg.unwrap(), style.bg.unwrap());
                assert!(ratio >= 4.4, "{name}: {ratio}");
            }
        }
    }

    #[test]
    fn a_zero_width_row_draws_nothing() {
        let theme = Theme::default();
        let mut buffer = RenderBuffer::new(4, 1, &theme.style);
        RowStyles::new(&theme, &theme.ui_style.dialog, true).paint(&mut buffer, 0, 0, 0);
        assert_eq!(buffer.cells[0].c, ' ');
    }

    #[test]
    fn placeholders_start_where_row_text_does() {
        let theme = Theme::default();
        let base = &theme.ui_style.dialog;
        let mut buffer = RenderBuffer::new(12, 2, &theme.style);
        Placeholder::Info("No matches at all").paint(&mut buffer, &theme, base, 1, 0, 10);
        Placeholder::Error("Failed").paint(&mut buffer, &theme, base, 1, 1, 10);
        assert_eq!(buffer.cells[3].c, 'N');
        assert_eq!(buffer.cells[11].c, ' ');
        assert_eq!(
            buffer.cells[15].style.fg,
            SurfacePalette::new(&theme, base).error.fg
        );
    }
}
