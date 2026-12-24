//! The document editing grammar and the source columns it lays text out in.

use serde::{Deserialize, Serialize};
use unicode_segmentation::UnicodeSegmentation;

use crate::{
    tab_stops::TabStops,
    unicode_utils::{document_cell_width, printable_ascii_coordinate},
};

/// Document editing grammar selected at startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum EditingModel {
    #[default]
    Vim,
    Helix,
}

// Source columns are the coordinates shared by document layout, hit testing,
// and overlays. Use the active editing model's unwrapped document columns.
impl EditingModel {
    pub(crate) fn source_cell_width(self, grapheme: &str, col: usize, tabs: &TabStops) -> usize {
        if grapheme == "\t" {
            return tabs.advance(col);
        }
        #[cfg(feature = "helix")]
        if self == Self::Helix {
            return felix_core::cell_width(grapheme, col, 1);
        }
        document_cell_width(grapheme)
    }

    pub(crate) fn source_column(
        self,
        line: &str,
        grapheme: usize,
        tab_width: impl Into<TabStops>,
    ) -> usize {
        if let Some(col) = printable_ascii_coordinate(line, grapheme, false) {
            return col;
        }
        let tabs = tab_width.into();
        line.graphemes(true)
            .take(grapheme)
            .fold(0, |col, g| col + self.source_cell_width(g, col, &tabs))
    }

    pub(crate) fn source_width(self, line: &str, tab_width: impl Into<TabStops>) -> usize {
        self.source_column(line, usize::MAX, tab_width)
    }

    pub(crate) fn source_grapheme(
        self,
        line: &str,
        column: usize,
        tab_width: impl Into<TabStops>,
    ) -> usize {
        if let Some(index) = printable_ascii_coordinate(line, column, true) {
            return index;
        }
        let tabs = tab_width.into();
        let mut col = 0;
        line.graphemes(true)
            .take_while(|g| {
                col += self.source_cell_width(g, col, &tabs);
                col <= column
            })
            .count()
    }
}
