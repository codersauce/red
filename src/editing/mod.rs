//! Reusable modal text editing without editor, terminal, LSP, or plugin ownership.
//!
//! File-backed editor windows and embedded plugin text areas share the same motion
//! resolver and transactional replacement primitive. A [`TextArea`] owns only an
//! unnamed [`crate::buffer::Buffer`] and surface-local interaction state; application
//! commands, filesystem access, LSP notifications, and rendering remain host concerns.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
/// Editor interaction mode used by keymaps, cursor styling, and selection.
pub enum Mode {
    /// Command-oriented navigation mode.
    Normal,
    /// Direct text insertion mode.
    Insert,
    /// Colon-command prompt.
    Command,
    /// Incremental search prompt.
    Search,
    /// Characterwise selection.
    Visual,
    /// Linewise selection.
    VisualLine,
    /// Rectangular selection.
    VisualBlock,
}

mod register;
mod rope_text;
pub use register::Content;
pub(crate) use register::ContentKind;
pub(crate) use rope_text::RopeText;
mod line_hunks;
mod motion;
mod multi_selection;
mod reflow;
mod textarea;

pub(crate) use line_hunks::{
    anchor_edits, changed_span, hunks_from_diff, line_after, line_anchor_edits, line_diff,
    line_hunks, map_line, preview_line_text, unified_diff, AnchorEdit, DiffLine, DiffLineKind,
    DiffStat, LineDiff, LineHunk,
};
pub use motion::{CharacterMotion, MotionResolver, TextObjectKind, TextObjectScope};
pub(crate) use multi_selection::{CharRange, SelectionSet};
pub(crate) use reflow::{plain_line, reflow_text, ReflowLine};
pub use textarea::{EditState, RegisterContent, TextArea, TextAreaOutcome};
