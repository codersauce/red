//! Red register contents, including rectangular and multi-cursor selections.

use super::Mode;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) enum ContentKind {
    Charwise,  // from Visual mode
    Linewise,  // from Visual Line mode
    Blockwise, // from Visual Block mode
}

impl From<Mode> for ContentKind {
    fn from(mode: Mode) -> Self {
        match mode {
            Mode::Visual => ContentKind::Charwise,
            Mode::VisualLine => ContentKind::Linewise,
            Mode::VisualBlock => ContentKind::Blockwise,
            _ => ContentKind::Charwise,
        }
    }
}

/// Register text and selection shape stored in session snapshots.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Content {
    pub(crate) kind: ContentKind,
    pub(crate) text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) multi_cursor_segments: Vec<String>,
}

impl Content {
    pub fn charwise(text: String) -> Self {
        Self {
            kind: ContentKind::Charwise,
            text,
            multi_cursor_segments: Vec::new(),
        }
    }

    /// Whole lines, so the text always ends with a line break. The last line of
    /// a file may come without one.
    pub fn linewise(mut text: String) -> Self {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        Self {
            kind: ContentKind::Linewise,
            text,
            multi_cursor_segments: Vec::new(),
        }
    }

    pub fn blockwise(text: String) -> Self {
        Self {
            kind: ContentKind::Blockwise,
            text,
            multi_cursor_segments: Vec::new(),
        }
    }

    pub(crate) fn multi_cursor_blockwise(segments: Vec<String>) -> Self {
        Self {
            kind: ContentKind::Blockwise,
            text: segments.join("\n"),
            multi_cursor_segments: segments,
        }
    }
}
