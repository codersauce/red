//! Split-tree ownership, stable window identity, viewport state, and terminal layout.
//!
//! [`WindowManager`] stores windows in a recursive [`Split`] tree. Tree-order indexes
//! are transient navigation handles, while [`WindowId`] remains stable across sibling
//! insertion and removal and is the correct identity for plugin resources. Layout
//! propagates terminal bounds through split ratios and updates each leaf window.
//!
//! Window cursor `x` values are grapheme indices and vertical goals are terminal display
//! columns. Buffer mutation and cursor validity remain editor responsibilities; this
//! module only owns per-window presentation and split topology.

pub use crate::window_types::{Direction, WindowId};
use crate::{
    buffer::{Buffer, BufferId},
    undo::{AnchorAffinity, AppliedTextEdit, TextPosition},
    unicode_utils::{
        char_to_grapheme, column_to_grapheme_with_tabs, grapheme_to_char,
        grapheme_to_column_with_tabs, trim_line_ending,
    },
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Zero-based column and row, ordered by row first. The view supplies the units.
pub struct Point {
    /// Horizontal coordinate.
    pub x: usize,
    /// Vertical coordinate.
    pub y: usize,
}

impl Point {
    /// Creates a point from a column and row.
    pub fn new(x: usize, y: usize) -> Self {
        Self { x, y }
    }
}

impl PartialOrd for Point {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some((self.y, self.x).cmp(&(other.y, other.x)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum CursorGoal {
    DisplayCol(usize),
    /// Keep the requested screen column even when a short row clamps the cursor.
    /// Physical-line motions use the most recent source display column instead.
    ScreenCol {
        screen_col: usize,
        display_col: usize,
    },
    LineEnd,
}

impl Default for CursorGoal {
    fn default() -> Self {
        Self::DisplayCol(0)
    }
}

static NEXT_WINDOW_ID: AtomicU64 = AtomicU64::new(0);

impl WindowId {
    fn next() -> Self {
        Self(NEXT_WINDOW_ID.fetch_add(1, Ordering::Relaxed))
    }
}

fn interval_gap(
    first_start: usize,
    first_len: usize,
    second_start: usize,
    second_len: usize,
) -> usize {
    let first_end = first_start.saturating_add(first_len);
    let second_end = second_start.saturating_add(second_len);
    second_start
        .saturating_sub(first_end)
        .max(first_start.saturating_sub(second_end))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DividerAxis {
    Vertical,
    Horizontal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SplitBranch {
    First,
    Second,
}

/// Stable split-tree path and original geometry for one draggable window divider.
#[derive(Debug, Clone)]
pub(crate) struct WindowDivider {
    axis: DividerAxis,
    path: Vec<SplitBranch>,
    origin: Point,
    size: (usize, usize),
}

impl WindowDivider {
    pub(crate) fn is_vertical(&self) -> bool {
        self.axis == DividerAxis::Vertical
    }

    pub(crate) fn coordinate_delta(&self, from: Point, to: Point) -> isize {
        let (from, to) = match self.axis {
            DividerAxis::Vertical => (from.x, to.x),
            DividerAxis::Horizontal => (from.y, to.y),
        };
        isize::try_from(to)
            .unwrap_or(isize::MAX)
            .saturating_sub(isize::try_from(from).unwrap_or(isize::MAX))
    }
}

/// Current terminal-cell segment occupied by one captured split divider.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DividerSpan {
    axis: DividerAxis,
    origin: Point,
    length: usize,
}

impl DividerSpan {
    /// Column, row, width and height of the painted line.
    pub(crate) fn cells(&self) -> (usize, usize, usize, usize) {
        match self.axis {
            DividerAxis::Vertical => (self.origin.x, self.origin.y, 1, self.length),
            DividerAxis::Horizontal => (self.origin.x, self.origin.y, self.length, 1),
        }
    }

    /// Checks one separator cell without confusing neighboring split junctions.
    pub(crate) fn contains(&self, x: usize, y: usize) -> bool {
        match self.axis {
            DividerAxis::Vertical => {
                x == self.origin.x
                    && y >= self.origin.y
                    && y < self.origin.y.saturating_add(self.length)
            }
            DividerAxis::Horizontal => {
                y == self.origin.y
                    && x >= self.origin.x
                    && x < self.origin.x.saturating_add(self.length)
            }
        }
    }

    pub(crate) fn moved_by(&self, delta: isize) -> Point {
        match self.axis {
            DividerAxis::Vertical => {
                Point::new(self.origin.x.saturating_add_signed(delta), self.origin.y)
            }
            DividerAxis::Horizontal => {
                Point::new(self.origin.x, self.origin.y.saturating_add_signed(delta))
            }
        }
    }
}

type Bounds = (Point, (usize, usize));

struct Partition {
    first: Bounds,
    second: Bounds,
    divider: DividerSpan,
}

/// Represents a single window displaying a buffer
#[derive(Debug, Clone)]
pub struct Window {
    /// Stable identity for this window within the current editor session.
    pub id: WindowId,

    /// Index of the buffer being displayed
    pub buffer_index: usize,

    /// Position of the window within the terminal (x, y)
    pub position: Point,

    /// Size of the window (width, height)
    pub size: (usize, usize),

    /// Top line of viewport (for vertical scrolling)
    pub vtop: usize,

    /// Left column of viewport (for horizontal scrolling)
    pub vleft: usize,

    /// First skipped display column when wrap mode scrolls within a long line.
    pub skipcol: usize,

    /// Whether this window wraps long lines.
    pub wrap: bool,
    /// Window-local override for rendered Markdown tables.
    pub(crate) markdown_tables: Option<bool>,
    /// Window-local override for inline Markdown concealment.
    pub(crate) markdown_conceal: Option<bool>,
    /// Window-local override for `==highlight==` marks.
    pub(crate) markdown_extended_marks: Option<bool>,
    /// Window-local override for rendered Mermaid diagrams.
    pub(crate) markdown_mermaid: Option<bool>,
    /// Window-local override for rendered YAML frontmatter.
    pub(crate) markdown_frontmatter: Option<bool>,
    /// Window-local override for rendered math.
    pub(crate) markdown_math: Option<bool>,

    /// Cursor x position (column) within the buffer
    pub cx: usize,

    /// Cursor y position (line) within the viewport
    pub cy: usize,

    /// Remembered `Ctrl-D`/`Ctrl-U` distance. `None` means half the window height.
    ///
    /// A count sets this. It stays in effect only while `scroll_height` matches
    /// the window's content height, which is how a resize returns to half a page.
    pub scroll_lines: Option<u16>,

    /// Content height `scroll_lines` was chosen for.
    pub scroll_height: u16,

    /// Display-column goal used when moving vertically.
    pub(crate) cursor_goal: CursorGoal,

    /// Whether this window is currently active
    pub active: bool,

    /// X offset of the viewport (for horizontal positioning)
    pub vx: usize,

    /// Cursor locations remembered for CTRL-O/CTRL-I navigation in this window.
    pub(crate) jump_list: Arc<JumpList>,
}

/// One edit-tracked destination in a window's jumplist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JumpEntry {
    pub(crate) buffer_id: BufferId,
    pub(crate) char_index: usize,
    pub(crate) fallback: TextPosition,
}

/// Window-local jumplist and its current traversal position.
#[derive(Debug, Clone, Default)]
pub(crate) struct JumpList {
    pub(crate) entries: Vec<JumpEntry>,
    pub(crate) index: usize,
    /// Destination used by Vim's previous-context mark (`''` and `` `` ``).
    pub(crate) previous_context: Option<JumpEntry>,
}

impl JumpList {
    pub(crate) fn positions(&self) -> impl Iterator<Item = &JumpEntry> {
        self.entries.iter().chain(self.previous_context.iter())
    }

    pub(crate) fn positions_mut(&mut self) -> impl Iterator<Item = &mut JumpEntry> {
        self.entries
            .iter_mut()
            .chain(self.previous_context.iter_mut())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct WindowView {
    cx: usize,
    vx: usize,
    cursor_goal: CursorGoal,
    vtop: usize,
    vleft: usize,
    skipcol: usize,
    cy: usize,
    wrap: bool,
}

impl WindowView {
    pub(crate) fn restore(&self, window: &mut Window) {
        window.vtop = self.vtop;
        window.vleft = self.vleft;
        window.skipcol = self.skipcol;
        window.wrap = self.wrap;
        window.cx = self.cx;
        window.cy = self.cy;
        window.cursor_goal = self.cursor_goal;
        window.vx = self.vx;
    }
}

impl Window {
    pub(crate) fn cursor_line(&self) -> usize {
        self.vtop.saturating_add(self.cy)
    }

    pub(crate) fn position_in_buffer(&self) -> (usize, usize, usize) {
        (self.cx, self.cursor_line(), self.vtop)
    }

    pub(crate) fn show_buffer(
        &mut self,
        index: usize,
        pos: (usize, usize),
        vtop: usize,
        vx: usize,
    ) {
        self.buffer_index = index;
        (self.cx, self.cy) = pos;
        self.cursor_goal = CursorGoal::default();
        self.vtop = vtop;
        self.vleft = 0;
        self.skipcol = 0;
        self.vx = vx;
    }

    pub(crate) fn view(&self) -> WindowView {
        WindowView {
            cx: self.cx,
            vx: self.vx,
            cursor_goal: self.cursor_goal,
            vtop: self.vtop,
            vleft: self.vleft,
            skipcol: self.skipcol,
            cy: self.cy,
            wrap: self.wrap,
        }
    }
}

impl Window {
    /// Render projections and fresh splits borrow history until it changes.
    pub(crate) fn jump_list_mut(&mut self) -> &mut JumpList {
        Arc::make_mut(&mut self.jump_list)
    }

    /// Creates a new window with the given buffer index and dimensions
    pub fn new(buffer_index: usize, position: Point, size: (usize, usize)) -> Self {
        Self {
            id: WindowId::next(),
            buffer_index,
            position,
            size,
            vtop: 0,
            vleft: 0,
            skipcol: 0,
            wrap: true,
            markdown_tables: None,
            markdown_conceal: None,
            markdown_extended_marks: None,
            markdown_mermaid: None,
            markdown_frontmatter: None,
            markdown_math: None,
            cx: 0,
            cy: 0,
            scroll_lines: None,
            scroll_height: 0,
            cursor_goal: CursorGoal::default(),
            active: false,
            vx: 0,
            jump_list: Arc::default(),
        }
    }

    /// Returns the visible width of the window (accounting for borders if any)
    pub fn inner_width(&self) -> usize {
        self.size.0
    }

    /// Returns the visible height of the window (accounting for borders if any)
    pub fn inner_height(&self) -> usize {
        self.size.1
    }

    /// Checks if a terminal position is within this window
    pub fn contains_position(&self, x: usize, y: usize) -> bool {
        x >= self.position.x
            && x < self.position.x + self.size.0
            && y >= self.position.y
            && y < self.position.y + self.size.1
    }

    /// Converts terminal coordinates to window-local coordinates
    pub fn terminal_to_local(&self, term_x: usize, term_y: usize) -> Option<(usize, usize)> {
        if self.contains_position(term_x, term_y) {
            Some((term_x - self.position.x, term_y - self.position.y))
        } else {
            None
        }
    }

    /// Converts window-local coordinates to terminal coordinates
    pub fn local_to_terminal(&self, local_x: usize, local_y: usize) -> (usize, usize) {
        (self.position.x + local_x, self.position.y + local_y)
    }
}

/// Represents a split in the window layout
#[derive(Debug, Clone)]
pub enum Split {
    /// A leaf node containing a window
    Window(Window),

    /// A horizontal split (top/bottom)
    Horizontal {
        /// Upper subtree.
        top: Box<Split>,
        /// Lower subtree.
        bottom: Box<Split>,
        /// Position of the split (0.0 = top, 1.0 = bottom)
        ratio: f32,
    },

    /// A vertical split (left/right)
    Vertical {
        /// Left subtree.
        left: Box<Split>,
        /// Right subtree.
        right: Box<Split>,
        /// Position of the split (0.0 = left, 1.0 = right)
        ratio: f32,
    },
}

/// Serializable split topology and per-leaf viewport state.
///
/// Stable window IDs are rebuilt on restore; `active_window_id` in the manager snapshot
/// refers to tree order for backward compatibility.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SplitSnapshot {
    /// One leaf displaying a saved buffer index.
    Window {
        /// Buffer index in the snapshot's buffer table.
        #[serde(alias = "bufferIndex")]
        buffer_index: usize,
        /// First visible buffer line.
        vtop: usize,
        /// First visible display column in non-wrapping mode.
        vleft: usize,
        /// Display columns skipped within a wrapped logical line.
        #[serde(default)]
        skipcol: usize,
        /// Whether long lines wrap.
        #[serde(default = "default_wrap")]
        wrap: bool,
        /// Grapheme cursor index.
        cx: usize,
        /// Cursor row relative to `vtop`.
        cy: usize,
        /// Remembered Ctrl-D/Ctrl-U distance. Absent uses half the window height.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scroll_lines: Option<u16>,
        /// Content height `scroll_lines` was chosen for.
        #[serde(default, skip_serializing_if = "u16_is_zero")]
        scroll_height: u16,
        /// Legacy viewport x offset.
        vx: usize,
    },
    /// Top-and-bottom child snapshots.
    Horizontal {
        /// Relative portion assigned to the top subtree.
        ratio: f32,
        /// Upper subtree.
        top: Box<SplitSnapshot>,
        /// Lower subtree.
        bottom: Box<SplitSnapshot>,
    },
    /// Left-and-right child snapshots.
    Vertical {
        /// Relative portion assigned to the left subtree.
        ratio: f32,
        /// Left subtree.
        left: Box<SplitSnapshot>,
        /// Right subtree.
        right: Box<SplitSnapshot>,
    },
}

fn default_wrap() -> bool {
    true
}

fn u16_is_zero(value: &u16) -> bool {
    *value == 0
}

/// Serializable window tree plus the active tree-order index.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WindowManagerSnapshot {
    /// Active window's tree-order index at capture time.
    #[serde(alias = "activeWindowId")]
    pub active_window_id: usize,
    /// Complete saved split topology.
    pub root: SplitSnapshot,
}

impl SplitSnapshot {
    fn retain(self, keep: &impl Fn(usize) -> bool) -> Option<Self> {
        match self {
            Self::Window { buffer_index, .. } => keep(buffer_index).then_some(self),
            Self::Horizontal { top, bottom, ratio } => {
                match (top.retain(keep), bottom.retain(keep)) {
                    (Some(top), Some(bottom)) => Some(Self::Horizontal {
                        ratio,
                        top: Box::new(top),
                        bottom: Box::new(bottom),
                    }),
                    (top, bottom) => top.or(bottom),
                }
            }
            Self::Vertical { left, right, ratio } => {
                match (left.retain(keep), right.retain(keep)) {
                    (Some(left), Some(right)) => Some(Self::Vertical {
                        ratio,
                        left: Box::new(left),
                        right: Box::new(right),
                    }),
                    (left, right) => left.or(right),
                }
            }
        }
    }

    /// Buffer indexes in tree order.
    fn buffers(&self) -> Vec<usize> {
        match self {
            Self::Window { buffer_index, .. } => vec![*buffer_index],
            Self::Horizontal {
                top: one,
                bottom: two,
                ..
            }
            | Self::Vertical {
                left: one,
                right: two,
                ..
            } => [one.buffers(), two.buffers()].concat(),
        }
    }
}

impl WindowManagerSnapshot {
    /// Leaves out the windows of buffers that are not saved, and gives their room to the
    /// others. Without any other window, this stays as it is.
    pub(crate) fn retain(self, keep: impl Fn(usize) -> bool) -> Self {
        let before = self.root.buffers();
        let before = before.iter().take(self.active_window_id);
        let active = before.filter(|buffer| keep(**buffer)).count();
        let Some(root) = self.root.clone().retain(&keep) else {
            return self;
        };
        Self {
            active_window_id: active.min(root.buffers().len() - 1),
            root,
        }
    }

    pub(crate) fn active_buffer(&self) -> Option<usize> {
        self.root.buffers().get(self.active_window_id).copied()
    }
}

impl Split {
    /// Creates a new window split
    pub fn new_window(buffer_index: usize, position: Point, size: (usize, usize)) -> Self {
        Split::Window(Window::new(buffer_index, position, size))
    }

    /// Recursively finds all windows in the split tree
    pub fn windows(&self) -> Vec<&Window> {
        match self {
            Split::Window(w) => vec![w],
            Split::Horizontal { top, bottom, .. } => {
                let mut windows = top.windows();
                windows.extend(bottom.windows());
                windows
            }
            Split::Vertical { left, right, .. } => {
                let mut windows = left.windows();
                windows.extend(right.windows());
                windows
            }
        }
    }

    /// Recursively finds all windows in the split tree (mutable)
    pub fn windows_mut(&mut self) -> Vec<&mut Window> {
        match self {
            Split::Window(w) => vec![w],
            Split::Horizontal { top, bottom, .. } => {
                let mut windows = top.windows_mut();
                windows.extend(bottom.windows_mut());
                windows
            }
            Split::Vertical { left, right, .. } => {
                let mut windows = left.windows_mut();
                windows.extend(right.windows_mut());
                windows
            }
        }
    }

    /// Recalculates window positions and sizes based on the split tree
    pub fn layout(&mut self, position: Point, size: (usize, usize)) {
        if let Split::Window(window) = self {
            window.position = position;
            window.size = size;
            return;
        }
        if let Some(layout) = self.partition(position, size) {
            let (first, second) = match self {
                Self::Horizontal { top, bottom, .. } => (top, bottom),
                Self::Vertical { left, right, .. } => (left, right),
                Self::Window(_) => unreachable!("a leaf has no partition"),
            };
            first.layout(layout.first.0, layout.first.1);
            second.layout(layout.second.0, layout.second.1);
        }
    }

    /// Reserve one separator cell and assign the rounding remainder to the second child.
    fn partition(&self, origin: Point, (width, height): (usize, usize)) -> Option<Partition> {
        let (axis, extent, ratio) = match self {
            Self::Window(_) => return None,
            Self::Vertical { ratio, .. } => (DividerAxis::Vertical, width, *ratio),
            Self::Horizontal { ratio, .. } => (DividerAxis::Horizontal, height, *ratio),
        };
        let available = extent.saturating_sub(1);
        let first = (available as f32 * ratio) as usize;
        let second = available.saturating_sub(first);
        let (first_size, divider_origin, length, second_size) = match axis {
            DividerAxis::Vertical => (
                (first, height),
                Point::new(origin.x.saturating_add(first), origin.y),
                height,
                (second, height),
            ),
            DividerAxis::Horizontal => (
                (width, first),
                Point::new(origin.x, origin.y.saturating_add(first)),
                width,
                (width, second),
            ),
        };
        let divider = DividerSpan {
            axis,
            origin: divider_origin,
            length,
        };
        Some(Partition {
            first: (origin, first_size),
            second: (divider.moved_by(1), second_size),
            divider,
        })
    }

    fn child(&self, branch: SplitBranch) -> Option<&Split> {
        match (self, branch) {
            (Self::Window(_), _) => None,
            (Self::Horizontal { top, .. }, SplitBranch::First)
            | (Self::Vertical { left: top, .. }, SplitBranch::First) => Some(top),
            (Self::Horizontal { bottom, .. }, SplitBranch::Second)
            | (Self::Vertical { right: bottom, .. }, SplitBranch::Second) => Some(bottom),
        }
    }

    /// Removes a leaf without recreating windows or changing surviving split ratios.
    fn detach_window(self, target_id: WindowId) -> Result<(Option<Self>, Window), Box<Self>> {
        match self {
            Self::Window(window) => {
                if window.id == target_id {
                    Ok((None, window))
                } else {
                    Err(Box::new(Self::Window(window)))
                }
            }
            Self::Horizontal { top, bottom, ratio } => match (*top).detach_window(target_id) {
                Ok((Some(top), window)) => Ok((
                    Some(Self::Horizontal {
                        top: Box::new(top),
                        bottom,
                        ratio,
                    }),
                    window,
                )),
                Ok((None, window)) => Ok((Some(*bottom), window)),
                Err(top) => match (*bottom).detach_window(target_id) {
                    Ok((Some(bottom), window)) => Ok((
                        Some(Self::Horizontal {
                            top,
                            bottom: Box::new(bottom),
                            ratio,
                        }),
                        window,
                    )),
                    Ok((None, window)) => Ok((Some(*top), window)),
                    Err(bottom) => Err(Box::new(Self::Horizontal { top, bottom, ratio })),
                },
            },
            Self::Vertical { left, right, ratio } => match (*left).detach_window(target_id) {
                Ok((Some(left), window)) => Ok((
                    Some(Self::Vertical {
                        left: Box::new(left),
                        right,
                        ratio,
                    }),
                    window,
                )),
                Ok((None, window)) => Ok((Some(*right), window)),
                Err(left) => match (*right).detach_window(target_id) {
                    Ok((Some(right), window)) => Ok((
                        Some(Self::Vertical {
                            left,
                            right: Box::new(right),
                            ratio,
                        }),
                        window,
                    )),
                    Ok((None, window)) => Ok((Some(*left), window)),
                    Err(right) => Err(Box::new(Self::Vertical { left, right, ratio })),
                },
            },
        }
    }

    fn snapshot(&self) -> SplitSnapshot {
        match self {
            Split::Window(window) => SplitSnapshot::Window {
                buffer_index: window.buffer_index,
                vtop: window.vtop,
                vleft: window.vleft,
                skipcol: window.skipcol,
                wrap: window.wrap,
                cx: window.cx,
                cy: window.cy,
                scroll_lines: window.scroll_lines,
                scroll_height: window.scroll_height,
                vx: window.vx,
            },
            Split::Horizontal { top, bottom, ratio } => SplitSnapshot::Horizontal {
                ratio: *ratio,
                top: Box::new(top.snapshot()),
                bottom: Box::new(bottom.snapshot()),
            },
            Split::Vertical { left, right, ratio } => SplitSnapshot::Vertical {
                ratio: *ratio,
                left: Box::new(left.snapshot()),
                right: Box::new(right.snapshot()),
            },
        }
    }

    fn from_snapshot(snapshot: &SplitSnapshot, buffer_map: &HashMap<usize, usize>) -> Option<Self> {
        match snapshot {
            SplitSnapshot::Window {
                buffer_index,
                vtop,
                vleft,
                skipcol,
                wrap,
                cx,
                cy,
                scroll_lines,
                scroll_height,
                vx,
            } => {
                let mapped_buffer = *buffer_map.get(buffer_index)?;
                let mut window = Window::new(mapped_buffer, Point::new(0, 0), (0, 0));
                window.vtop = *vtop;
                window.vleft = *vleft;
                window.skipcol = *skipcol;
                window.wrap = *wrap;
                window.cx = *cx;
                window.cy = *cy;
                window.scroll_lines = *scroll_lines;
                window.scroll_height = *scroll_height;
                window.vx = *vx;
                Some(Split::Window(window))
            }
            SplitSnapshot::Horizontal { top, bottom, ratio } => Some(Split::Horizontal {
                ratio: *ratio,
                top: Box::new(Self::from_snapshot(top, buffer_map)?),
                bottom: Box::new(Self::from_snapshot(bottom, buffer_map)?),
            }),
            SplitSnapshot::Vertical { left, right, ratio } => Some(Split::Vertical {
                ratio: *ratio,
                left: Box::new(Self::from_snapshot(left, buffer_map)?),
                right: Box::new(Self::from_snapshot(right, buffer_map)?),
            }),
        }
    }
}

/// Which live windows participate in the current terminal presentation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum WindowPresentation {
    #[default]
    All,
    Zoomed(WindowId),
    Hidden,
}

/// A remembered split tree. See [`WindowManager::arrangement`].
#[derive(Debug, Clone)]
pub(crate) struct WindowArrangement {
    root: Split,
    active: Option<WindowId>,
}

/// Manages windows and their layout
pub struct WindowManager {
    /// The root of the split tree
    root: Split,

    /// Currently active window ID (index in the windows list)
    active_window_id: usize,
    presentation: WindowPresentation,
}

/// Commands place their own cursor. Workspace edits move the focused view
/// with the text just like other windows showing the same buffer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FollowEdits {
    Siblings,
    All { inserting: bool },
}

impl FollowEdits {
    fn includes(self, window: &Window, index: usize) -> bool {
        window.buffer_index == index && (!window.active || self != Self::Siblings)
    }
}

/// Track a document's ordered replacements against the view each window
/// still displays. The rope snapshot shares its storage until text is changed.
pub(crate) struct TrackedViews {
    scope: FollowEdits,
    before: ropey::Rope,
    edits: Vec<AppliedTextEdit>,
    tabs: crate::tab_stops::TabStops,
    heights: Vec<usize>,
}

impl TrackedViews {
    pub(crate) fn observe(&mut self, edit: AppliedTextEdit, before: &str, after: &str) {
        if before.is_empty()
            || after.is_empty()
            || edit.end_char - edit.start_char == 1 && edit.new_char_len == 1
        {
            self.edits.push(edit);
        } else {
            self.edits
                .extend(crate::editing::anchor_edits(edit.start_char, before, after));
        }
    }

    fn offset(&self, start: usize) -> usize {
        self.edits
            .iter()
            .fold(start, |n, edit| edit.transform(n, AnchorAffinity::Right))
    }

    /// Shift an unaffected line by offset alone. Typing in one window should
    /// never require segmenting a huge Unicode line elsewhere in the document.
    fn shifted_line(&self, row: usize, buffer: &Buffer) -> Option<usize> {
        let line = self.before.get_line(row)?;
        let mut start = self.before.line_to_char(row);
        let mut end = start + line.len_chars();
        for edit in &self.edits {
            if edit.end_char >= start && edit.start_char <= end {
                return None;
            }
            start = edit.transform(start, AnchorAffinity::Right);
            end = edit.transform(end, AnchorAffinity::Right);
        }
        Some(buffer.contents_snapshot().char_to_line(start))
    }

    /// Observes the edits that replace `hunks`.
    pub(crate) fn observe_hunks(&mut self, hunks: &[crate::editing::LineHunk]) {
        for hunk in hunks.iter().rev() {
            let old = self.before.slice(hunk.old_chars.clone()).to_string();
            let edit = AppliedTextEdit {
                start_char: hunk.old_chars.start,
                end_char: hunk.old_chars.end,
                new_char_len: hunk.new_text.chars().count(),
            };
            self.observe(edit, &old, &hunk.new_text);
        }
    }

    /// Like [`Self::place`], but text that is added right at `place` comes after it.
    pub(crate) fn place_before_added(&self, place: TextPosition, buffer: &Buffer) -> TextPosition {
        if place.character == 0 {
            return self.place(place, buffer);
        }
        let line = place.line.min(self.before.len_lines() - 1);
        let at = self.before.line_to_char(line) + place.character;
        buffer.char_idx_to_position(self.offset(at).min(self.offset(at - 1) + 1))
    }

    /// Where the text at `place` is now.
    pub(crate) fn place(&self, place: TextPosition, buffer: &Buffer) -> TextPosition {
        if let Some(line) = self.shifted_line(place.line, buffer) {
            return TextPosition::new(line, place.character);
        }
        let line = place.line.min(self.before.len_lines() - 1);
        let at = self.before.line_to_char(line) + place.character;
        buffer.char_idx_to_position(self.offset(at))
    }

    fn map(&self, row: usize, column: impl FnOnce(&str) -> usize, buffer: &Buffer) -> TextPosition {
        let row = row.min(self.before.len_lines() - 1);
        let text = self.before.line(row).to_string();
        let line = trim_line_ending(&text);
        let at = self.before.line_to_char(row) + grapheme_to_char(line, column(line));
        buffer.char_idx_to_position(self.offset(at))
    }
}

impl Window {
    pub(crate) fn fit_height(&mut self, height: usize) {
        let new_row = self.cy.min(height.saturating_sub(1));
        if self.cy != new_row {
            self.vtop = self.cursor_line() - new_row;
            self.cy = new_row;
            self.skipcol = 0;
        }
    }

    fn follow_edits(&mut self, views: &TrackedViews, buffer: &Buffer, height: usize) {
        let original = self.cursor_line();
        let inserting = self.active && matches!(views.scope, FollowEdits::All { inserting: true });
        let last_row = if inserting {
            buffer.len()
        } else {
            buffer.last_navigable_line()
        };
        let row = if let Some(row) = views
            .shifted_line(original, buffer)
            .filter(|row| *row <= last_row)
        {
            row
        } else {
            let pos = views.map(original, |_| self.cx, buffer);
            let row = pos.line.min(last_row);
            let text = buffer.get(row).unwrap_or_default();
            let line = trim_line_ending(&text);
            let len = crate::unicode_utils::grapheme_len(line);
            let last = if inserting {
                len
            } else {
                len.saturating_sub(1)
            };
            self.cx = char_to_grapheme(line, pos.character).min(last);
            if self.cursor_goal == CursorGoal::LineEnd {
                self.cx = last;
            } else if !views
                .before
                .get_line(original)
                .is_some_and(|old| old == text.as_str())
            {
                self.cursor_goal = CursorGoal::DisplayCol(grapheme_to_column_with_tabs(
                    line,
                    self.cx,
                    &views.tabs,
                ));
            }
            row
        };
        let top = if self.skipcol == 0 {
            let index = views
                .before
                .line_to_char(self.vtop.min(views.before.len_lines() - 1));
            buffer.contents_snapshot().char_to_line(views.offset(index))
        } else if let Some(top) = views.shifted_line(self.vtop, buffer) {
            top
        } else {
            let pos = views.map(
                self.vtop,
                |line| column_to_grapheme_with_tabs(line, self.skipcol, &views.tabs),
                buffer,
            );
            let text = buffer.get(pos.line).unwrap_or_default();
            let line = trim_line_ending(&text);
            self.skipcol = grapheme_to_column_with_tabs(
                line,
                char_to_grapheme(line, pos.character),
                &views.tabs,
            );
            pos.line
        };
        self.vtop = top.min(row);
        self.cy = row - self.vtop;
        self.fit_height(height);
    }
}

impl WindowManager {
    pub(crate) fn track_views(
        &self,
        buffer: &Buffer,
        scope: FollowEdits,
        tab_stops: impl FnOnce() -> crate::tab_stops::TabStops,
        height: impl Fn(&Window) -> usize,
    ) -> Option<TrackedViews> {
        if scope == FollowEdits::Siblings && matches!(self.root, Split::Window(_)) {
            return None;
        }
        let index = self.active_window()?.buffer_index;
        let heights = self
            .windows()
            .into_iter()
            .filter(|w| scope.includes(w, index))
            .map(height)
            .collect::<Vec<_>>();
        (!heights.is_empty()).then(|| TrackedViews {
            scope,
            before: buffer.contents_snapshot(),
            edits: Vec::new(),
            tabs: tab_stops(),
            heights,
        })
    }

    pub(crate) fn adjust_views(&mut self, buffer: &Buffer, views: TrackedViews) {
        let index = self.active_window().expect("focused window").buffer_index;
        for (window, &height) in self
            .windows_mut()
            .into_iter()
            .filter(|w| views.scope.includes(w, index))
            .zip(&views.heights)
        {
            window.follow_edits(&views, buffer, height);
        }
    }
}

impl WindowManager {
    /// Creates a new WindowManager with a single window
    pub fn new(buffer_index: usize, terminal_size: (usize, usize)) -> Self {
        let mut root = Split::Window(Window::new(
            buffer_index,
            Point::new(0, 0),
            (terminal_size.0, terminal_size.1.saturating_sub(2)), // Leave room for status/command line
        ));

        // Set the first window as active
        if let Split::Window(w) = &mut root {
            w.active = true;
        }

        Self {
            root,
            active_window_id: 0,
            presentation: WindowPresentation::All,
        }
    }

    /// Captures split topology and per-window viewport state.
    pub fn snapshot(&self) -> WindowManagerSnapshot {
        WindowManagerSnapshot {
            active_window_id: self.active_window_id,
            root: self.root.snapshot(),
        }
    }

    /// Restores a window manager after remapping saved buffer indexes.
    ///
    /// Returns `None` when every saved leaf refers to a buffer that was not restored.
    /// Terminal geometry is recomputed rather than trusted from the snapshot.
    pub fn from_snapshot(
        snapshot: &WindowManagerSnapshot,
        terminal_size: (usize, usize),
        buffer_map: &HashMap<usize, usize>,
    ) -> Option<Self> {
        let mut root = Split::from_snapshot(&snapshot.root, buffer_map)?;
        root.layout(
            Point::new(0, 0),
            (terminal_size.0, terminal_size.1.saturating_sub(2)),
        );

        let mut manager = Self {
            root,
            active_window_id: 0,
            presentation: WindowPresentation::All,
        };
        let window_count = manager.root.windows().len();
        if window_count == 0 {
            return None;
        }
        manager.set_active(snapshot.active_window_id.min(window_count - 1));
        Some(manager)
    }

    /// Remembers how the windows are arranged, to come back to it later.
    pub(crate) fn arrangement(&self) -> WindowArrangement {
        WindowArrangement {
            root: self.root.clone(),
            active: self.active_stable_window_id(),
        }
    }

    /// The splits, their sizes and line wrapping, for telling whether they changed.
    /// The size of the screen has no part in it.
    pub(crate) fn shape(&self) -> String {
        fn describe(node: &Split) -> String {
            match node {
                Split::Window(window) => format!("{:?}{}", window.id, window.wrap),
                Split::Horizontal { top, bottom, ratio } => {
                    format!("({}/{}:{ratio})", describe(top), describe(bottom))
                }
                Split::Vertical { left, right, ratio } => {
                    format!("({}|{}:{ratio})", describe(left), describe(right))
                }
            }
        }
        describe(&self.root)
    }

    /// Goes back to a remembered arrangement.
    ///
    /// Windows keep what they show now: only the splits, their sizes, line wrapping
    /// and the active window go back. A window opened since is dropped. One closed since
    /// comes back if `closed` still knows the index of its buffer, which can have moved.
    pub(crate) fn restore_arrangement(
        &mut self,
        saved: &WindowArrangement,
        closed: &HashMap<WindowId, usize>,
    ) -> Option<()> {
        fn rebuild(
            node: &Split,
            live: &WindowManager,
            closed: &HashMap<WindowId, usize>,
        ) -> Option<Split> {
            let both =
                |a: Option<Split>, b: Option<Split>, join: &dyn Fn(_, _) -> Split| match (a, b) {
                    (Some(a), Some(b)) => Some(join(Box::new(a), Box::new(b))),
                    (a, b) => a.or(b),
                };
            match node {
                Split::Window(saved) => {
                    let mut window = match live.window(saved.id) {
                        Some(window) => window.clone(),
                        None => {
                            let mut window = saved.clone();
                            window.buffer_index = *closed.get(&saved.id)?;
                            window
                        }
                    };
                    if window.wrap != saved.wrap {
                        window.wrap = saved.wrap;
                        (window.vleft, window.skipcol) = (0, 0);
                    }
                    Some(Split::Window(window))
                }
                Split::Horizontal { top, bottom, ratio } => both(
                    rebuild(top, live, closed),
                    rebuild(bottom, live, closed),
                    &|top, bottom| Split::Horizontal {
                        top,
                        bottom,
                        ratio: *ratio,
                    },
                ),
                Split::Vertical { left, right, ratio } => both(
                    rebuild(left, live, closed),
                    rebuild(right, live, closed),
                    &|left, right| Split::Vertical {
                        left,
                        right,
                        ratio: *ratio,
                    },
                ),
            }
        }
        let (origin, size) = self.layout_geometry()?;
        self.root = rebuild(&saved.root, self, closed)?;
        self.root.layout(origin, size);
        let active = saved.active.and_then(|id| self.window_index(id));
        self.set_active(active.unwrap_or(0));
        Some(())
    }

    /// Returns the currently active window
    pub fn active_window(&self) -> Option<&Window> {
        self.window_at_index(self.active_window_id)
    }

    /// Returns the currently active window (mutable)
    pub fn active_window_mut(&mut self) -> Option<&mut Window> {
        self.window_at_index_mut(self.active_window_id)
    }

    /// Returns the stable identity of the active window.
    pub fn active_stable_window_id(&self) -> Option<WindowId> {
        self.active_window().map(|window| window.id)
    }

    /// Finds a window by its stable identity.
    pub fn window(&self, id: WindowId) -> Option<&Window> {
        Self::find_window_recursive(&self.root, id, &mut 0).map(|(_, window)| window)
    }

    /// Returns the current tree-order index for a stable window identity.
    pub fn window_index(&self, id: WindowId) -> Option<usize> {
        Self::find_window_recursive(&self.root, id, &mut 0).map(|(index, _)| index)
    }

    /// Returns a window by its current tree-order index.
    pub fn window_at_index(&self, index: usize) -> Option<&Window> {
        Self::get_window_recursive(&self.root, &mut 0, index)
    }

    /// Returns the number of windows without allocating a flattened list.
    pub fn window_count(&self) -> usize {
        Self::count_windows(&self.root)
    }

    fn get_window_recursive<'a>(
        node: &'a Split,
        current_id: &mut usize,
        target_id: usize,
    ) -> Option<&'a Window> {
        match node {
            Split::Window(window) => {
                if *current_id == target_id {
                    Some(window)
                } else {
                    *current_id += 1;
                    None
                }
            }
            Split::Horizontal { top, bottom, .. } => {
                Self::get_window_recursive(top, current_id, target_id)
                    .or_else(|| Self::get_window_recursive(bottom, current_id, target_id))
            }
            Split::Vertical { left, right, .. } => {
                Self::get_window_recursive(left, current_id, target_id)
                    .or_else(|| Self::get_window_recursive(right, current_id, target_id))
            }
        }
    }

    fn find_window_recursive<'a>(
        node: &'a Split,
        id: WindowId,
        current_id: &mut usize,
    ) -> Option<(usize, &'a Window)> {
        match node {
            Split::Window(window) => {
                let index = *current_id;
                *current_id += 1;
                (window.id == id).then_some((index, window))
            }
            Split::Horizontal { top, bottom, .. } => {
                Self::find_window_recursive(top, id, current_id)
                    .or_else(|| Self::find_window_recursive(bottom, id, current_id))
            }
            Split::Vertical { left, right, .. } => {
                Self::find_window_recursive(left, id, current_id)
                    .or_else(|| Self::find_window_recursive(right, id, current_id))
            }
        }
    }

    fn window_at_index_mut(&mut self, index: usize) -> Option<&mut Window> {
        match Self::leaf_mut(&mut self.root, &mut 0, index)? {
            Split::Window(window) => Some(window),
            _ => None,
        }
    }

    fn leaf_mut<'a>(
        node: &'a mut Split,
        current: &mut usize,
        index: usize,
    ) -> Option<&'a mut Split> {
        match node {
            Split::Window(_) => {
                let selected = *current == index;
                *current += 1;
                selected.then_some(node)
            }
            Split::Horizontal {
                top: first,
                bottom: second,
                ..
            }
            | Split::Vertical {
                left: first,
                right: second,
                ..
            } => Self::leaf_mut(first, current, index)
                .or_else(|| Self::leaf_mut(second, current, index)),
        }
    }

    /// Returns all windows
    pub fn windows(&self) -> Vec<&Window> {
        self.root.windows()
    }

    /// Returns all windows (mutable)
    pub fn windows_mut(&mut self) -> Vec<&mut Window> {
        self.root.windows_mut()
    }

    pub(crate) fn set_presentation(&mut self, presentation: WindowPresentation) {
        self.presentation = presentation;
    }

    pub(crate) fn is_presented(&self, id: WindowId) -> bool {
        match self.presentation {
            WindowPresentation::All => true,
            WindowPresentation::Zoomed(target) => target == id,
            WindowPresentation::Hidden => false,
        }
    }

    pub(crate) fn presents_dividers(&self) -> bool {
        self.presentation == WindowPresentation::All
    }

    /// Updates the layout when terminal is resized
    pub fn resize(&mut self, terminal_size: (usize, usize)) {
        self.resize_with_origin(Point::new(0, 0), terminal_size);
    }

    /// Recomputes layout under an explicit terminal origin.
    pub fn resize_with_origin(&mut self, position: Point, terminal_size: (usize, usize)) {
        let size = (terminal_size.0, terminal_size.1.saturating_sub(2));
        self.root.layout(position, size);
        if let WindowPresentation::Zoomed(id) = self.presentation {
            if let Some(index) = self.window_index(id) {
                if let Some(window) = self.window_at_index_mut(index) {
                    window.position = position;
                    window.size = size;
                }
            }
        }
    }

    /// Sets the active window by ID
    pub fn set_active(&mut self, window_id: usize) {
        // Deactivate all windows
        for window in self.root.windows_mut() {
            window.active = false;
        }

        // Activate the selected window
        if let Some(window) = self.root.windows_mut().get_mut(window_id) {
            window.active = true;
            self.active_window_id = window_id;
        }
    }

    /// Finds the window at the given terminal position
    pub fn window_at_position(&self, x: usize, y: usize) -> Option<(usize, &Window)> {
        self.root
            .windows()
            .iter()
            .enumerate()
            .find(|(_, w)| self.is_presented(w.id) && w.contains_position(x, y))
            .map(|(id, w)| (id, *w))
    }

    /// Finds the split divider actually painted at a terminal-cell position.
    pub(crate) fn divider_at_position(&self, x: usize, y: usize) -> Option<WindowDivider> {
        if !self.presents_dividers() {
            return None;
        }
        let (origin, size) = self.layout_geometry()?;
        let mut path = Vec::new();
        Self::find_divider(&self.root, origin, size, x, y, &mut path)
    }

    /// Resolves a captured divider against the current split-tree geometry.
    pub(crate) fn divider_span(&self, divider: &WindowDivider) -> Option<DividerSpan> {
        if !self.presents_dividers() {
            return None;
        }
        let (origin, size) = self.layout_geometry()?;
        Self::find_divider_span(&self.root, origin, size, &divider.path, divider.axis)
    }

    /// Resizes only the captured divider while preserving root origin and focus.
    pub(crate) fn resize_divider(&mut self, divider: &WindowDivider, x: usize, y: usize) -> bool {
        let Some((root_origin, root_size)) = self.layout_geometry() else {
            return false;
        };

        let (available, requested, preferred_minimum) = match divider.axis {
            DividerAxis::Vertical => (
                divider.size.0.saturating_sub(1),
                x.saturating_sub(divider.origin.x),
                10usize,
            ),
            DividerAxis::Horizontal => (
                divider.size.1.saturating_sub(1),
                y.saturating_sub(divider.origin.y),
                3usize,
            ),
        };
        if available < 2 {
            return false;
        }

        let minimum = if available >= preferred_minimum.saturating_mul(2) {
            preferred_minimum
        } else {
            1
        };
        let split = requested.clamp(minimum, available.saturating_sub(minimum));
        let next_ratio = (split as f32 + 0.5) / available as f32;
        let Some(ratio) = Self::divider_ratio_mut(&mut self.root, &divider.path, divider.axis)
        else {
            return false;
        };
        if (*ratio - next_ratio).abs() <= f32::EPSILON {
            return false;
        }

        *ratio = next_ratio;
        self.root.layout(root_origin, root_size);
        self.set_active(self.active_window_id);
        true
    }

    /// Grows or shrinks the active split by terminal cells, independent of its side.
    pub(crate) fn resize_window_by_cells(&mut self, direction: Direction, amount: usize) -> bool {
        if amount == 0 {
            return false;
        }

        let (axis, grow) = match direction {
            Direction::Right => (DividerAxis::Vertical, true),
            Direction::Left => (DividerAxis::Vertical, false),
            Direction::Down => (DividerAxis::Horizontal, true),
            Direction::Up => (DividerAxis::Horizontal, false),
        };
        let Some(window) = self.active_window().cloned() else {
            return false;
        };
        let Some((divider, position, positive_edge)) = self
            .window_divider_on_edge(&window, axis, /*positive_edge*/ true)
            .map(|(divider, position)| (divider, position, true))
            .or_else(|| {
                self.window_divider_on_edge(&window, axis, /*positive_edge*/ false)
                    .map(|(divider, position)| (divider, position, false))
            })
        else {
            return false;
        };

        let toward_higher_coordinates = grow == positive_edge;
        let (x, y) = match axis {
            DividerAxis::Vertical => (
                if toward_higher_coordinates {
                    position.x.saturating_add(amount)
                } else {
                    position.x.saturating_sub(amount)
                },
                position.y,
            ),
            DividerAxis::Horizontal => (
                position.x,
                if toward_higher_coordinates {
                    position.y.saturating_add(amount)
                } else {
                    position.y.saturating_sub(amount)
                },
            ),
        };

        self.resize_divider(&divider, x, y)
    }

    fn window_divider_on_edge(
        &self,
        window: &Window,
        axis: DividerAxis,
        positive_edge: bool,
    ) -> Option<(WindowDivider, Point)> {
        match axis {
            DividerAxis::Vertical => {
                let x = if positive_edge {
                    window.position.x.saturating_add(window.size.0)
                } else {
                    window.position.x.checked_sub(1)?
                };
                let end = window.position.y.saturating_add(window.size.1);
                (window.position.y..end).find_map(|y| {
                    let divider = self.divider_at_position(x, y)?;
                    (divider.axis == axis).then_some((divider, Point::new(x, y)))
                })
            }
            DividerAxis::Horizontal => {
                let y = if positive_edge {
                    window.position.y.saturating_add(window.size.1)
                } else {
                    window.position.y.checked_sub(1)?
                };
                let end = window.position.x.saturating_add(window.size.0);
                (window.position.x..end).find_map(|x| {
                    let divider = self.divider_at_position(x, y)?;
                    (divider.axis == axis).then_some((divider, Point::new(x, y)))
                })
            }
        }
    }

    fn find_divider(
        node: &Split,
        origin: Point,
        size: (usize, usize),
        x: usize,
        y: usize,
        path: &mut Vec<SplitBranch>,
    ) -> Option<WindowDivider> {
        if x < origin.x
            || x >= origin.x.saturating_add(size.0)
            || y < origin.y
            || y >= origin.y.saturating_add(size.1)
        {
            return None;
        }

        let layout = node.partition(origin, size)?;
        let axis = layout.divider.axis;
        if layout.divider.contains(x, y) {
            return Some(WindowDivider {
                axis,
                path: path.clone(),
                origin,
                size,
            });
        }
        let in_first = match axis {
            DividerAxis::Vertical => x < layout.divider.origin.x,
            DividerAxis::Horizontal => y < layout.divider.origin.y,
        };
        let (branch, (origin, size)) = if in_first {
            (SplitBranch::First, layout.first)
        } else {
            (SplitBranch::Second, layout.second)
        };
        path.push(branch);
        let found = Self::find_divider(node.child(branch)?, origin, size, x, y, path);
        path.pop();
        found
    }

    fn find_divider_span(
        node: &Split,
        origin: Point,
        size: (usize, usize),
        path: &[SplitBranch],
        axis: DividerAxis,
    ) -> Option<DividerSpan> {
        let layout = node.partition(origin, size)?;
        if let Some((branch, remaining)) = path.split_first() {
            let (origin, size) = match branch {
                SplitBranch::First => layout.first,
                SplitBranch::Second => layout.second,
            };
            return Self::find_divider_span(node.child(*branch)?, origin, size, remaining, axis);
        }
        let extent = match axis {
            DividerAxis::Vertical => size.0,
            DividerAxis::Horizontal => size.1,
        };
        (axis == layout.divider.axis && extent > 1 && layout.divider.length > 0)
            .then_some(layout.divider)
    }

    fn divider_ratio_mut<'a>(
        node: &'a mut Split,
        path: &[SplitBranch],
        axis: DividerAxis,
    ) -> Option<&'a mut f32> {
        let Some((branch, remaining)) = path.split_first() else {
            return match (node, axis) {
                (Split::Vertical { ratio, .. }, DividerAxis::Vertical)
                | (Split::Horizontal { ratio, .. }, DividerAxis::Horizontal) => Some(ratio),
                _ => None,
            };
        };

        let child = match (node, branch) {
            (Split::Vertical { left, .. }, SplitBranch::First) => left.as_mut(),
            (Split::Vertical { right, .. }, SplitBranch::Second) => right.as_mut(),
            (Split::Horizontal { top, .. }, SplitBranch::First) => top.as_mut(),
            (Split::Horizontal { bottom, .. }, SplitBranch::Second) => bottom.as_mut(),
            (Split::Window(_), _) => return None,
        };
        Self::divider_ratio_mut(child, remaining, axis)
    }

    /// Splits the active window horizontally.
    pub fn split_horizontal(&mut self, new_buffer_index: usize) -> Option<()> {
        self.split_active(new_buffer_index, DividerAxis::Horizontal)
    }

    /// Splits the active window vertically.
    pub fn split_vertical(&mut self, new_buffer_index: usize) -> Option<()> {
        self.split_active(new_buffer_index, DividerAxis::Vertical)
    }

    fn split_active(&mut self, new_buffer_index: usize, axis: DividerAxis) -> Option<()> {
        let active = self.active_window_id;
        self.split_leaf(active, new_buffer_index, axis)?;
        self.set_active(active + 1);
        crate::log!(
            "Split {axis:?}, active window {} with buffer {new_buffer_index}",
            self.active_window_id
        );
        Some(())
    }

    /// Splits the window at a tree-order index, side by side if `beside`, and leaves the
    /// active window active. The new window follows it in tree order.
    pub fn split_behind(
        &mut self,
        index: usize,
        new_buffer_index: usize,
        beside: bool,
    ) -> Option<()> {
        let axis = if beside {
            DividerAxis::Vertical
        } else {
            DividerAxis::Horizontal
        };
        let active = self.active_window_id;
        self.split_leaf(index, new_buffer_index, axis)?;
        self.set_active(active + usize::from(index < active));
        Some(())
    }

    fn split_leaf(
        &mut self,
        index: usize,
        new_buffer_index: usize,
        axis: DividerAxis,
    ) -> Option<()> {
        let (origin, size) = self.layout_geometry()?;
        let leaf = Self::leaf_mut(&mut self.root, &mut 0, index)?;
        let Split::Window(window) = leaf else {
            return None;
        };
        let mut new_window = Window::new(new_buffer_index, window.position, window.size);
        new_window.wrap = window.wrap;
        new_window.markdown_tables = window.markdown_tables;
        new_window.markdown_conceal = window.markdown_conceal;
        new_window.markdown_extended_marks = window.markdown_extended_marks;
        new_window.markdown_mermaid = window.markdown_mermaid;
        new_window.markdown_frontmatter = window.markdown_frontmatter;
        new_window.markdown_math = window.markdown_math;
        new_window.jump_list = window.jump_list.clone();
        if new_buffer_index == window.buffer_index {
            // Both windows go on at the same place, as in Vim.
            new_window.cx = window.cx;
            new_window.cy = window.cy;
            new_window.cursor_goal = window.cursor_goal;
            new_window.vtop = window.vtop;
            new_window.vleft = window.vleft;
            new_window.skipcol = window.skipcol;
            new_window.vx = window.vx;
        }

        let first = Box::new(Split::Window(window.clone()));
        let second = Box::new(Split::Window(new_window));
        *leaf = match axis {
            DividerAxis::Horizontal => Split::Horizontal {
                top: first,
                bottom: second,
                ratio: 0.5,
            },
            DividerAxis::Vertical => Split::Vertical {
                left: first,
                right: second,
                ratio: 0.5,
            },
        };
        self.root.layout(origin, size);
        Some(())
    }

    /// Rotate the immediate container of the focused leaf, preserving both
    /// children, their share of the available space, and stable view IDs.
    #[cfg(feature = "helix")]
    pub fn transpose_active_split(&mut self) -> Option<()> {
        fn transpose(node: &mut Split, active: WindowId) -> bool {
            let (a, b, ratio, vertical) = match node {
                Split::Window(_) => return false,
                Split::Horizontal { top, bottom, ratio } => (top, bottom, *ratio, false),
                Split::Vertical { left, right, ratio } => (left, right, *ratio, true),
            };
            if !matches!(**a,Split::Window(ref w) if w.id==active)
                && !matches!(**b,Split::Window(ref w) if w.id==active)
            {
                return transpose(a, active) || transpose(b, active);
            }
            *node = if vertical {
                Split::Horizontal {
                    top: a.clone(),
                    bottom: b.clone(),
                    ratio,
                }
            } else {
                Split::Vertical {
                    left: a.clone(),
                    right: b.clone(),
                    ratio,
                }
            };
            true
        }
        let active = self.active_stable_window_id()?;
        let (origin, size) = self.layout_geometry()?;
        transpose(&mut self.root, active).then(|| self.root.layout(origin, size))
    }

    /// Exchange neighboring leaf views while preserving the split tree and its geometry.
    pub fn swap_adjacent(&mut self, direction: Direction) -> Option<()> {
        let target = self.find_window_in_direction(direction)?;
        let active = self.active_window_id();
        let mut windows = self.windows_mut();
        let (first, rest) = windows.split_at_mut(active.max(target));
        let a = &mut first[active.min(target)];
        let b = &mut rest[0];
        std::mem::swap(&mut **a, &mut **b);
        std::mem::swap(&mut a.size, &mut b.size);
        std::mem::swap(&mut a.position, &mut b.position);
        self.set_active(target);
        Some(())
    }

    /// Moves the active window to the requested full-height or full-width outer edge.
    ///
    /// Returns `None` when there is only one window or the active window already
    /// occupies the requested edge.
    pub fn move_window_to_edge(&mut self, direction: Direction) -> Option<()> {
        let active_window = self.active_window()?;
        let active_id = active_window.id;

        let already_at_edge = match (&self.root, direction) {
            (Split::Window(_), _) => true,
            (Split::Vertical { left, .. }, Direction::Left) => {
                matches!(left.as_ref(), Split::Window(window) if window.id == active_id)
            }
            (Split::Vertical { right, .. }, Direction::Right) => {
                matches!(right.as_ref(), Split::Window(window) if window.id == active_id)
            }
            (Split::Horizontal { top, .. }, Direction::Up) => {
                matches!(top.as_ref(), Split::Window(window) if window.id == active_id)
            }
            (Split::Horizontal { bottom, .. }, Direction::Down) => {
                matches!(bottom.as_ref(), Split::Window(window) if window.id == active_id)
            }
            _ => false,
        };
        if already_at_edge {
            return None;
        }

        let (origin, size) = self.layout_geometry()?;
        let (remaining, window) = self.detach_active()?;

        self.root = match direction {
            Direction::Left => Split::Vertical {
                left: Box::new(Split::Window(window)),
                right: Box::new(remaining),
                ratio: 0.5,
            },
            Direction::Right => Split::Vertical {
                left: Box::new(remaining),
                right: Box::new(Split::Window(window)),
                ratio: 0.5,
            },
            Direction::Up => Split::Horizontal {
                top: Box::new(Split::Window(window)),
                bottom: Box::new(remaining),
                ratio: 0.5,
            },
            Direction::Down => Split::Horizontal {
                top: Box::new(remaining),
                bottom: Box::new(Split::Window(window)),
                ratio: 0.5,
            },
        };
        self.root.layout(origin, size);
        self.set_active(self.window_index(active_id)?);
        Some(())
    }

    /// Closes the active window
    pub fn close_window(&mut self) -> Option<()> {
        use crate::log;

        // Can't close if there's only one window
        let window_count = self.root.windows().len();
        if window_count <= 1 {
            log!("Cannot close the last window");
            return None;
        }

        log!(
            "Closing window {} of {}",
            self.active_window_id,
            window_count
        );

        // Get the terminal bounds before modification
        let (origin, (width, height)) = self.layout_geometry()?;

        let (mut remaining, _) = self.detach_active()?;
        // Closing a split balances the surviving layout.
        Self::balance_split(&mut remaining);
        self.root = remaining;
        self.root.layout(origin, (width, height));
        self.set_active(self.active_window_id.min(window_count - 2));
        log!("Window closed. New window count: {}", window_count - 1);
        Some(())
    }

    fn detach_active(&mut self) -> Option<(Split, Window)> {
        let active_window = self.active_window()?;
        let active_id = active_window.id;
        let placeholder = Split::Window(active_window.clone());
        let root = std::mem::replace(&mut self.root, placeholder);
        match root.detach_window(active_id) {
            Ok((Some(remaining), window)) => Some((remaining, window)),
            Ok((None, window)) => {
                self.root = Split::Window(window);
                None
            }
            Err(root) => {
                self.root = *root;
                None
            }
        }
    }

    /// Get the active window ID
    pub fn active_window_id(&self) -> usize {
        self.active_window_id
    }

    /// Resize the active window in the given direction
    pub fn resize_window(&mut self, direction: Direction, amount: usize) -> Option<()> {
        use crate::log;

        // Get the terminal bounds before modification
        let (origin, (width, height)) = self.layout_geometry()?;

        // Find the split containing the active window and adjust its ratio
        let active_id = self.active_window_id;
        let active_window = self.active_window()?;
        let window_info = (
            active_window.position.x,
            active_window.position.y,
            active_window.size.0,
            active_window.size.1,
        );

        log!(
            "Attempting to resize window {} in direction {:?} by {}",
            active_id,
            direction,
            amount
        );
        log!(
            "Active window at ({}, {}) with size {}x{}",
            window_info.0,
            window_info.1,
            window_info.2,
            window_info.3
        );

        if Self::adjust_split_ratio(&mut self.root, active_id, direction, amount) {
            // Recalculate layout after adjusting ratios
            self.root.layout(origin, (width, height));
            log!(
                "Window resized successfully in direction {:?} by {}",
                direction,
                amount
            );
            Some(())
        } else {
            log!(
                "Could not resize window in direction {:?} - no matching split found",
                direction
            );
            None
        }
    }

    /// Resets every split ratio so windows share space evenly.
    pub fn balance_windows(&mut self) -> Option<()> {
        if self.root.windows().len() <= 1 {
            return None;
        }

        let (origin, (width, height)) = self.layout_geometry()?;
        Self::balance_split(&mut self.root);
        self.root.layout(origin, (width, height));
        self.set_active(self.active_window_id);
        Some(())
    }

    fn balance_split(node: &mut Split) {
        match node {
            Split::Window(_) => {}
            Split::Horizontal { top, bottom, ratio } => {
                *ratio = 0.5;
                Self::balance_split(top);
                Self::balance_split(bottom);
            }
            Split::Vertical { left, right, ratio } => {
                *ratio = 0.5;
                Self::balance_split(left);
                Self::balance_split(right);
            }
        }
    }

    /// Expands the active window along each ancestor split while preserving layout.
    pub fn maximize_window(&mut self) -> Option<()> {
        if self.root.windows().len() <= 1 {
            return None;
        }

        let (origin, (width, height)) = self.layout_geometry()?;
        let mut current_id = 0;
        let maximized =
            Self::maximize_window_recursive(&mut self.root, &mut current_id, self.active_window_id);

        if maximized {
            self.root.layout(origin, (width, height));
            self.set_active(self.active_window_id);
            Some(())
        } else {
            None
        }
    }

    fn maximize_window_recursive(
        node: &mut Split,
        current_id: &mut usize,
        target_id: usize,
    ) -> bool {
        match node {
            Split::Window(_) => {
                let found = *current_id == target_id;
                *current_id += 1;
                found
            }
            Split::Horizontal { top, bottom, ratio } => {
                if Self::maximize_window_recursive(top, current_id, target_id) {
                    *ratio = 0.9;
                    true
                } else if Self::maximize_window_recursive(bottom, current_id, target_id) {
                    *ratio = 0.1;
                    true
                } else {
                    false
                }
            }
            Split::Vertical { left, right, ratio } => {
                if Self::maximize_window_recursive(left, current_id, target_id) {
                    *ratio = 0.9;
                    true
                } else if Self::maximize_window_recursive(right, current_id, target_id) {
                    *ratio = 0.1;
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Collapses the layout to just the active window, matching Vim's `:only`.
    pub fn only_window(&mut self) -> Option<()> {
        let window_count = self.root.windows().len();
        if window_count <= 1 {
            return None;
        }

        let mut window = self.active_window()?.clone();
        let (origin, (width, height)) = self.layout_geometry()?;
        window.position = origin;
        window.size = (width, height);
        window.active = true;

        self.root = Split::Window(window);
        self.active_window_id = 0;
        Some(())
    }

    /// Adjusts the outermost split on the requested axis containing a valid leaf index.
    fn adjust_split_ratio(
        node: &mut Split,
        index: usize,
        direction: Direction,
        amount: usize,
    ) -> bool {
        let step = amount as f32 * 0.05;
        let (first, second) = match (node, direction) {
            (Split::Window(_), _) => return false,
            (Split::Horizontal { ratio, .. }, Direction::Down)
            | (Split::Vertical { ratio, .. }, Direction::Right) => {
                *ratio = (*ratio + step).min(0.9);
                return true;
            }
            (Split::Horizontal { ratio, .. }, Direction::Up)
            | (Split::Vertical { ratio, .. }, Direction::Left) => {
                *ratio = (*ratio - step).max(0.1);
                return true;
            }
            (Split::Horizontal { top, bottom, .. }, _) => (top, bottom),
            (Split::Vertical { left, right, .. }, _) => (left, right),
        };
        let count = Self::count_windows(first);
        if index < count {
            Self::adjust_split_ratio(first, index, direction, amount)
        } else {
            Self::adjust_split_ratio(second, index - count, direction, amount)
        }
    }

    fn count_windows(node: &Split) -> usize {
        match node {
            Split::Window(_) => 1,
            Split::Horizontal { top, bottom, .. }
            | Split::Vertical {
                left: top,
                right: bottom,
                ..
            } => Self::count_windows(top) + Self::count_windows(bottom),
        }
    }

    /// Find the window in the given direction from the active window
    pub fn find_window_in_direction(&self, direction: Direction) -> Option<usize> {
        let windows = self.root.windows();
        let active_window = self.active_window()?;

        let mut best_candidate: Option<(usize, i32)> = None; // (window_id, distance)

        for (id, window) in windows.iter().enumerate() {
            if id == self.active_window_id {
                continue;
            }

            // Calculate relative position
            let (dx, dy) = match direction {
                Direction::Left => {
                    // Window should be to the left
                    if window.position.x + window.size.0 <= active_window.position.x {
                        let dx = active_window.position.x as i32
                            - (window.position.x + window.size.0) as i32;
                        let dy = (window.position.y as i32 - active_window.position.y as i32).abs();
                        (dx, dy)
                    } else {
                        continue;
                    }
                }
                Direction::Right => {
                    // Window should be to the right
                    if window.position.x >= active_window.position.x + active_window.size.0 {
                        let dx = window.position.x as i32
                            - (active_window.position.x + active_window.size.0) as i32;
                        let dy = (window.position.y as i32 - active_window.position.y as i32).abs();
                        (dx, dy)
                    } else {
                        continue;
                    }
                }
                Direction::Up => {
                    // Window should be above
                    if window.position.y + window.size.1 <= active_window.position.y {
                        let dy = active_window.position.y as i32
                            - (window.position.y + window.size.1) as i32;
                        let dx = (window.position.x as i32 - active_window.position.x as i32).abs();
                        (dx, dy)
                    } else {
                        continue;
                    }
                }
                Direction::Down => {
                    // Window should be below
                    if window.position.y >= active_window.position.y + active_window.size.1 {
                        let dy = window.position.y as i32
                            - (active_window.position.y + active_window.size.1) as i32;
                        let dx = (window.position.x as i32 - active_window.position.x as i32).abs();
                        (dx, dy)
                    } else {
                        continue;
                    }
                }
            };

            // Calculate distance (prefer windows that are directly in line)
            let distance = match direction {
                Direction::Left | Direction::Right => dx + dy * 10, // Penalize vertical offset
                Direction::Up | Direction::Down => dy + dx * 10,    // Penalize horizontal offset
            };

            // Update best candidate if this is closer
            match best_candidate {
                None => best_candidate = Some((id, distance)),
                Some((_, best_distance)) => {
                    if distance < best_distance {
                        best_candidate = Some((id, distance));
                    }
                }
            }
        }

        best_candidate.map(|(id, _)| id)
    }

    /// Find the best-aligned window on the edge opposite `direction`.
    pub fn find_window_across_edge(&self, direction: Direction) -> Option<usize> {
        let windows = self.root.windows();
        let active_window = self.active_window()?;
        let layout_left = windows.iter().map(|window| window.position.x).min()?;
        let layout_top = windows.iter().map(|window| window.position.y).min()?;
        let layout_right = windows
            .iter()
            .map(|window| window.position.x.saturating_add(window.size.0))
            .max()?;
        let layout_bottom = windows
            .iter()
            .map(|window| window.position.y.saturating_add(window.size.1))
            .max()?;

        windows
            .iter()
            .enumerate()
            .filter(|(id, _)| *id != self.active_window_id)
            .min_by_key(|(id, window)| {
                let window_right = window.position.x.saturating_add(window.size.0);
                let window_bottom = window.position.y.saturating_add(window.size.1);
                let (edge_distance, orthogonal_gap, orthogonal_offset) = match direction {
                    Direction::Left => (
                        layout_right.saturating_sub(window_right),
                        interval_gap(
                            active_window.position.y,
                            active_window.size.1,
                            window.position.y,
                            window.size.1,
                        ),
                        active_window.position.y.abs_diff(window.position.y),
                    ),
                    Direction::Right => (
                        window.position.x.saturating_sub(layout_left),
                        interval_gap(
                            active_window.position.y,
                            active_window.size.1,
                            window.position.y,
                            window.size.1,
                        ),
                        active_window.position.y.abs_diff(window.position.y),
                    ),
                    Direction::Up => (
                        layout_bottom.saturating_sub(window_bottom),
                        interval_gap(
                            active_window.position.x,
                            active_window.size.0,
                            window.position.x,
                            window.size.0,
                        ),
                        active_window.position.x.abs_diff(window.position.x),
                    ),
                    Direction::Down => (
                        window.position.y.saturating_sub(layout_top),
                        interval_gap(
                            active_window.position.x,
                            active_window.size.0,
                            window.position.x,
                            window.size.0,
                        ),
                        active_window.position.x.abs_diff(window.position.x),
                    ),
                };
                (edge_distance, orthogonal_gap, orthogonal_offset, *id)
            })
            .map(|(id, _)| id)
    }

    /// Returns the current editor origin and dimensions without including docked panes.
    fn layout_geometry(&self) -> Option<(Point, (usize, usize))> {
        let windows = self.root.windows();
        if windows.is_empty() {
            return None;
        }

        let mut min_x = usize::MAX;
        let mut min_y = usize::MAX;
        let mut max_x = 0;
        let mut max_y = 0;

        for window in windows {
            min_x = min_x.min(window.position.x);
            min_y = min_y.min(window.position.y);
            max_x = max_x.max(window.position.x.saturating_add(window.size.0));
            max_y = max_y.max(window.position.y.saturating_add(window.size.1));
        }

        Some((
            Point::new(min_x, min_y),
            (max_x.saturating_sub(min_x), max_y.saturating_sub(min_y)),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertical_split_divider_hit_testing_finds_the_actual_shared_column() {
        let mut manager = WindowManager::new(/*buffer_index*/ 0, (80, 26));
        manager.split_vertical(/*new_buffer_index*/ 1).unwrap();

        let divider = manager
            .divider_at_position(/*x*/ 39, /*y*/ 8)
            .expect("the rendered vertical split should be draggable");

        assert_eq!(divider.axis, DividerAxis::Vertical);
        assert!(divider.path.is_empty());
        assert!(manager.divider_at_position(/*x*/ 38, /*y*/ 8).is_none());
        assert!(manager.divider_at_position(/*x*/ 40, /*y*/ 8).is_none());
        assert!(manager.divider_at_position(/*x*/ 39, /*y*/ 24).is_none());
    }

    #[test]
    fn horizontal_split_divider_hit_testing_finds_the_actual_shared_row() {
        let mut manager = WindowManager::new(/*buffer_index*/ 0, (80, 26));
        manager.split_horizontal(/*new_buffer_index*/ 1).unwrap();

        let divider = manager
            .divider_at_position(/*x*/ 12, /*y*/ 11)
            .expect("the rendered horizontal split should be draggable");

        assert_eq!(divider.axis, DividerAxis::Horizontal);
        assert!(manager.divider_at_position(/*x*/ 12, /*y*/ 10).is_none());
        assert!(manager.divider_at_position(/*x*/ 12, /*y*/ 12).is_none());
    }

    #[test]
    fn vertical_divider_span_follows_the_captured_split() {
        let mut manager = WindowManager::new(/*buffer_index*/ 0, (80, 26));
        manager.split_vertical(/*new_buffer_index*/ 1).unwrap();
        let divider = manager
            .divider_at_position(/*x*/ 39, /*y*/ 8)
            .expect("the original split must be draggable");

        let original = manager
            .divider_span(&divider)
            .expect("the original divider must have a visible span");
        assert!(original.contains(/*x*/ 39, /*y*/ 0));
        assert!(original.contains(/*x*/ 39, /*y*/ 23));
        assert!(!original.contains(/*x*/ 38, /*y*/ 8));
        assert!(!original.contains(/*x*/ 39, /*y*/ 24));

        assert!(manager.resize_divider(&divider, /*x*/ 54, /*y*/ 8));
        let moved = manager
            .divider_span(&divider)
            .expect("the same captured split must retain a visible span");
        assert!(moved.contains(/*x*/ 54, /*y*/ 0));
        assert!(moved.contains(/*x*/ 54, /*y*/ 23));
        assert!(!moved.contains(/*x*/ 39, /*y*/ 8));
    }

    #[test]
    fn horizontal_divider_span_follows_the_captured_split() {
        let mut manager = WindowManager::new(/*buffer_index*/ 0, (80, 26));
        manager.split_horizontal(/*new_buffer_index*/ 1).unwrap();
        let divider = manager
            .divider_at_position(/*x*/ 12, /*y*/ 11)
            .expect("the original split must be draggable");

        let original = manager
            .divider_span(&divider)
            .expect("the original divider must have a visible span");
        assert!(original.contains(/*x*/ 0, /*y*/ 11));
        assert!(original.contains(/*x*/ 79, /*y*/ 11));
        assert!(!original.contains(/*x*/ 12, /*y*/ 10));
        assert!(!original.contains(/*x*/ 80, /*y*/ 11));

        assert!(manager.resize_divider(&divider, /*x*/ 12, /*y*/ 16));
        let moved = manager
            .divider_span(&divider)
            .expect("the same captured split must retain a visible span");
        assert!(moved.contains(/*x*/ 0, /*y*/ 16));
        assert!(moved.contains(/*x*/ 79, /*y*/ 16));
        assert!(!moved.contains(/*x*/ 12, /*y*/ 11));
    }

    #[test]
    fn dragging_a_vertical_divider_preserves_window_identity_and_focus() {
        let mut manager = WindowManager::new(/*buffer_index*/ 0, (80, 26));
        manager.split_vertical(/*new_buffer_index*/ 1).unwrap();
        let active_id = manager.active_stable_window_id();
        let divider = manager.divider_at_position(/*x*/ 39, /*y*/ 5).unwrap();

        assert!(manager.resize_divider(&divider, /*x*/ 54, /*y*/ 5));

        assert_eq!(manager.active_stable_window_id(), active_id);
        assert_eq!(manager.windows()[0].size.0, 54);
        assert_eq!(manager.windows()[1].position.x, 55);
        assert_eq!(manager.windows()[1].size.0, 25);
        assert!(manager.divider_at_position(/*x*/ 54, /*y*/ 5).is_some());
    }

    #[test]
    fn vim_width_resize_grows_and_shrinks_either_side_by_exact_cells() {
        for active_window in [0, 1] {
            let mut manager = WindowManager::new(/*buffer_index*/ 0, (80, 26));
            manager.split_vertical(/*new_buffer_index*/ 1).unwrap();
            manager.set_active(active_window);
            let before = manager.active_window().unwrap().size.0;

            assert!(manager.resize_window_by_cells(Direction::Right, /*amount*/ 3));
            assert_eq!(manager.active_window().unwrap().size.0, before + 3);

            assert!(manager.resize_window_by_cells(Direction::Left, /*amount*/ 3));
            assert_eq!(manager.active_window().unwrap().size.0, before);
            assert_eq!(manager.active_window_id(), active_window);
        }
    }

    #[test]
    fn vim_height_resize_grows_and_shrinks_either_side_by_exact_cells() {
        for active_window in [0, 1] {
            let mut manager = WindowManager::new(/*buffer_index*/ 0, (80, 26));
            manager.split_horizontal(/*new_buffer_index*/ 1).unwrap();
            manager.set_active(active_window);
            let before = manager.active_window().unwrap().size.1;

            assert!(manager.resize_window_by_cells(Direction::Down, /*amount*/ 2));
            assert_eq!(manager.active_window().unwrap().size.1, before + 2);

            assert!(manager.resize_window_by_cells(Direction::Up, /*amount*/ 2));
            assert_eq!(manager.active_window().unwrap().size.1, before);
            assert_eq!(manager.active_window_id(), active_window);
        }
    }

    #[test]
    fn dragging_a_nested_divider_preserves_unrelated_split_ratios() {
        let mut manager = nested_window_manager();
        let active_id = manager.active_stable_window_id();
        let divider = manager
            .divider_at_position(/*x*/ 5, /*y*/ 11)
            .expect("the nested left-hand horizontal divider should be draggable");

        assert_eq!(divider.axis, DividerAxis::Horizontal);
        assert_eq!(divider.path, vec![SplitBranch::First]);
        assert!(manager.resize_divider(&divider, /*x*/ 5, /*y*/ 16));

        assert_eq!(manager.active_stable_window_id(), active_id);
        assert!(contains_split_ratio(&manager.root, 0.3));
        assert!(matches!(
            &manager.root,
            Split::Vertical { ratio, .. } if (*ratio - 0.5).abs() < f32::EPSILON
        ));
        assert!(manager.divider_at_position(/*x*/ 5, /*y*/ 16).is_some());
    }

    #[test]
    fn nested_divider_span_excludes_the_outer_split_and_follows_resize() {
        let mut manager = nested_window_manager();
        let divider = manager
            .divider_at_position(/*x*/ 5, /*y*/ 11)
            .expect("the nested divider must be draggable");

        let original = manager
            .divider_span(&divider)
            .expect("the nested divider must have a visible span");
        assert!(original.contains(/*x*/ 0, /*y*/ 11));
        assert!(original.contains(/*x*/ 38, /*y*/ 11));
        assert!(!original.contains(/*x*/ 39, /*y*/ 11));
        assert!(!original.contains(/*x*/ 40, /*y*/ 11));

        assert!(manager.resize_divider(&divider, /*x*/ 5, /*y*/ 16));
        let moved = manager
            .divider_span(&divider)
            .expect("the nested divider must follow its current split geometry");
        assert!(moved.contains(/*x*/ 0, /*y*/ 16));
        assert!(moved.contains(/*x*/ 38, /*y*/ 16));
        assert!(!moved.contains(/*x*/ 39, /*y*/ 16));
        assert!(!moved.contains(/*x*/ 5, /*y*/ 11));
    }

    #[test]
    fn dragging_a_split_preserves_nonzero_editor_origin() {
        let mut manager = WindowManager::new(/*buffer_index*/ 0, (80, 26));
        manager.split_vertical(/*new_buffer_index*/ 1).unwrap();
        manager.resize_with_origin(Point::new(/*x*/ 20, /*y*/ 3), (60, 25));
        let divider = manager
            .divider_at_position(/*x*/ 49, /*y*/ 8)
            .expect("a panel-offset editor divider should remain draggable");

        assert!(manager.resize_divider(&divider, /*x*/ 55, /*y*/ 8));

        assert_eq!(manager.windows()[0].position, Point::new(20, 3));
        assert_eq!(manager.windows()[0].size.0, 35);
        assert_eq!(manager.windows()[1].position, Point::new(56, 3));
        assert!(manager.windows().into_iter().all(|window| {
            window.position.x >= 20
                && window.position.x.saturating_add(window.size.0) <= 80
                && window.position.y >= 3
                && window.position.y.saturating_add(window.size.1) <= 26
        }));
    }

    #[test]
    fn extreme_divider_drags_preserve_nonempty_child_windows() {
        let mut manager = WindowManager::new(/*buffer_index*/ 0, (8, 8));
        manager.split_vertical(/*new_buffer_index*/ 1).unwrap();
        let divider = manager.divider_at_position(/*x*/ 3, /*y*/ 2).unwrap();

        assert!(manager.resize_divider(&divider, /*x*/ 0, /*y*/ 2));
        assert!(manager
            .windows()
            .into_iter()
            .all(|window| window.size.0 >= 1));
        assert!(manager.resize_divider(&divider, usize::MAX, /*y*/ 2));
        assert!(manager
            .windows()
            .into_iter()
            .all(|window| window.size.0 >= 1));
    }

    #[test]
    fn resize_reaches_nested_split_after_outer_membership_check() {
        let mut manager = WindowManager::new(0, (80, 26));
        manager.split_vertical(0).unwrap();
        manager.set_active(0);
        manager.split_horizontal(0).unwrap();

        assert_eq!(manager.active_window_id(), 1);
        let before_height = manager.active_window().unwrap().size.1;

        assert!(manager.resize_window(Direction::Up, 1).is_some());

        let after_height = manager.active_window().unwrap().size.1;
        assert!(
            after_height > before_height,
            "bottom-left nested window should grow upward"
        );
    }

    #[test]
    fn resizing_single_window_reports_noop() {
        let mut manager = WindowManager::new(0, (80, 26));

        assert!(manager.resize_window(Direction::Right, 1).is_none());
    }

    #[test]
    fn stable_window_ids_survive_tree_reordering() {
        let mut manager = WindowManager::new(0, (80, 26));
        let original_id = manager.active_stable_window_id().unwrap();
        manager.split_vertical(1).unwrap();
        let new_id = manager.active_stable_window_id().unwrap();

        manager.set_active(0);
        manager.close_window().unwrap();

        assert_ne!(original_id, new_id);
        assert_eq!(manager.active_window_id(), 0);
        assert_eq!(manager.active_stable_window_id(), Some(new_id));
        assert_eq!(manager.window_index(new_id), Some(0));
        assert!(manager.window(original_id).is_none());
    }

    #[test]
    fn split_ids_are_never_reused_after_close() {
        let mut manager = WindowManager::new(0, (80, 26));
        manager.split_vertical(1).unwrap();
        let closed_id = manager.active_stable_window_id().unwrap();
        manager.close_window().unwrap();
        manager.split_vertical(2).unwrap();

        assert!(manager.active_stable_window_id().unwrap() > closed_id);
    }

    #[test]
    fn close_first_window_in_split_keeps_sibling() {
        let mut manager = WindowManager::new(0, (80, 26));
        manager.split_vertical(0).unwrap();
        manager.set_active(0);

        assert!(manager.close_window().is_some());

        assert_eq!(manager.windows().len(), 1);
        assert_eq!(manager.active_window_id(), 0);
    }

    #[test]
    fn closing_a_nested_window_balances_the_remaining_layout() {
        let mut windows = WindowManager::new(0, (80, 24));
        windows.split_vertical(1).unwrap();
        windows.resize_window(Direction::Left, 4).unwrap();
        windows.split_horizontal(2).unwrap();
        windows.close_window().unwrap();
        let Split::Vertical { ratio, .. } = windows.root else {
            panic!("expected the outer split")
        };
        assert_eq!(ratio, 0.5);
        assert_eq!(windows.active_window().unwrap().buffer_index, 1);
    }

    #[test]
    fn balance_windows_restores_even_split_ratios() {
        let mut manager = WindowManager::new(0, (80, 26));
        manager.split_vertical(0).unwrap();
        manager.set_active(0);

        assert!(manager.resize_window(Direction::Right, 4).is_some());
        let resized_width = manager.active_window().unwrap().size.0;

        assert!(manager.balance_windows().is_some());

        assert!(manager.active_window().unwrap().size.0 < resized_width);
        assert_eq!(manager.active_window().unwrap().size.0, 39);
        assert_eq!(manager.active_window_id(), 0);
    }

    #[test]
    fn window_zoom_preserves_nested_layout_and_stable_ids() {
        let mut manager = nested_window_manager();
        manager.resize_window(Direction::Right, 3);
        let before = manager.snapshot();
        let ids = manager
            .windows()
            .iter()
            .map(|window| window.id)
            .collect::<Vec<_>>();
        let target = manager.active_stable_window_id().unwrap();

        manager.set_presentation(WindowPresentation::Zoomed(target));
        manager.resize_with_origin(Point::new(0, 0), (120, 32));
        assert_eq!(manager.active_window().unwrap().size, (120, 30));
        assert_eq!(manager.window_at_position(0, 0).unwrap().1.id, target);
        assert!(manager.divider_at_position(39, 4).is_none());
        assert_eq!(manager.snapshot(), before);

        manager.resize((100, 26));
        assert_eq!(manager.active_window().unwrap().size, (100, 24));
        manager.set_presentation(WindowPresentation::All);
        manager.resize((100, 26));
        assert!(manager.active_window().unwrap().size.0 < 100);
        assert_eq!(manager.snapshot(), before);
        assert_eq!(
            manager
                .windows()
                .iter()
                .map(|window| window.id)
                .collect::<Vec<_>>(),
            ids
        );

        manager.set_presentation(WindowPresentation::Hidden);
        assert!(manager.window_at_position(0, 0).is_none());
        assert!(!manager.is_presented(target));
    }

    #[test]
    fn maximize_window_expands_active_window() {
        let mut manager = WindowManager::new(0, (80, 26));
        manager.split_vertical(0).unwrap();
        manager.set_active(1);
        let initial_width = manager.active_window().unwrap().size.0;

        assert!(manager.maximize_window().is_some());

        assert!(manager.active_window().unwrap().size.0 > initial_width);
        assert_eq!(manager.active_window_id(), 1);
    }

    #[test]
    fn only_window_collapses_to_active_window() {
        let mut manager = WindowManager::new(0, (80, 26));
        manager.split_vertical(1).unwrap();
        manager.active_window_mut().unwrap().vtop = 3;
        manager.active_window_mut().unwrap().cx = 4;
        manager.active_window_mut().unwrap().cy = 5;

        assert!(manager.only_window().is_some());

        assert_eq!(manager.windows().len(), 1);
        assert_eq!(manager.active_window_id(), 0);
        let window = manager.active_window().unwrap();
        assert_eq!(window.buffer_index, 1);
        assert_eq!(window.vtop, 3);
        assert_eq!(window.cx, 4);
        assert_eq!(window.cy, 5);
        assert_eq!(window.position, Point::new(0, 0));
        assert_eq!(window.size, (80, 24));
        assert!(window.active);
    }

    #[test]
    fn snapshot_round_trips_split_layout() {
        let mut manager = WindowManager::new(0, (80, 26));
        manager.split_vertical(1).unwrap();
        manager.active_window_mut().unwrap().vtop = 12;

        let snapshot = manager.snapshot();
        let original_ids = manager
            .windows()
            .into_iter()
            .map(|window| window.id)
            .collect::<Vec<_>>();
        let buffer_map = HashMap::from([(0, 3), (1, 4)]);
        let restored = WindowManager::from_snapshot(&snapshot, (100, 30), &buffer_map).unwrap();

        assert_eq!(restored.windows().len(), 2);
        assert_eq!(restored.active_window_id(), manager.active_window_id());
        assert_eq!(restored.active_window().unwrap().buffer_index, 4);
        assert_eq!(restored.active_window().unwrap().vtop, 12);
        assert!(restored
            .windows()
            .into_iter()
            .all(|window| !original_ids.contains(&window.id)));
    }

    #[test]
    fn indexed_window_access_matches_tree_order() {
        let mut manager = WindowManager::new(0, (80, 26));
        manager.split_vertical(1).unwrap();
        manager.set_active(0);
        manager.split_horizontal(2).unwrap();

        let windows = manager.windows();
        assert_eq!(windows.len(), 3);
        assert_eq!(manager.window_count(), windows.len());
        for (index, window) in windows.iter().enumerate() {
            assert_eq!(
                manager.window_at_index(index).map(|found| found.id),
                Some(window.id)
            );
            assert_eq!(manager.window_index(window.id), Some(index));
            assert_eq!(
                manager.window(window.id).map(|found| found.id),
                Some(window.id)
            );
        }
        assert!(manager.window_at_index(windows.len()).is_none());
    }

    fn nested_window_manager() -> WindowManager {
        let mut manager = WindowManager::new(0, (80, 26));
        manager.split_vertical(1).unwrap();
        manager.split_horizontal(2).unwrap();
        manager.set_active(0);
        manager.split_horizontal(3).unwrap();

        let Split::Vertical { right, .. } = &mut manager.root else {
            panic!("expected a vertical outer split");
        };
        let Split::Horizontal { ratio, .. } = right.as_mut() else {
            panic!("expected a horizontal right-hand split");
        };
        *ratio = 0.3;
        manager.resize((80, 26));
        manager
    }

    fn contains_split_ratio(split: &Split, expected: f32) -> bool {
        match split {
            Split::Window(_) => false,
            Split::Horizontal { top, bottom, ratio } => {
                (*ratio - expected).abs() < f32::EPSILON
                    || contains_split_ratio(top, expected)
                    || contains_split_ratio(bottom, expected)
            }
            Split::Vertical { left, right, ratio } => {
                (*ratio - expected).abs() < f32::EPSILON
                    || contains_split_ratio(left, expected)
                    || contains_split_ratio(right, expected)
            }
        }
    }

    #[test]
    fn wrapped_navigation_uses_the_opposite_edge_and_preserves_alignment() {
        let mut manager = nested_window_manager();

        for (active, direction, expected) in [
            (0, Direction::Left, 2),
            (1, Direction::Left, 3),
            (2, Direction::Right, 0),
            (3, Direction::Right, 1),
            (0, Direction::Up, 1),
            (2, Direction::Up, 3),
            (1, Direction::Down, 0),
            (3, Direction::Down, 2),
        ] {
            manager.set_active(active);
            assert_eq!(manager.find_window_across_edge(direction), Some(expected));
        }
    }

    #[test]
    fn wrapped_navigation_has_no_target_for_a_single_window() {
        let manager = WindowManager::new(/*buffer_index*/ 0, (80, 26));

        for direction in [
            Direction::Left,
            Direction::Right,
            Direction::Up,
            Direction::Down,
        ] {
            assert_eq!(manager.find_window_across_edge(direction), None);
        }
    }

    #[test]
    fn move_window_to_each_edge_preserves_identity_state_and_unaffected_ratios() {
        for direction in [
            Direction::Left,
            Direction::Right,
            Direction::Up,
            Direction::Down,
        ] {
            let mut manager = nested_window_manager();
            let original_ids = manager
                .windows()
                .into_iter()
                .map(|window| window.id)
                .collect::<Vec<_>>();
            let window = manager.active_window_mut().unwrap();
            window.vtop = 7;
            window.vleft = 4;
            window.skipcol = 3;
            window.wrap = false;
            window.cx = 9;
            window.cy = 2;
            window.cursor_goal = CursorGoal::DisplayCol(11);
            window.vx = 5;
            let original_id = window.id;

            assert!(manager.move_window_to_edge(direction).is_some());

            let moved = manager.active_window().unwrap();
            assert_eq!(moved.id, original_id);
            assert_eq!(moved.buffer_index, 3);
            assert_eq!(moved.vtop, 7);
            assert_eq!(moved.vleft, 4);
            assert_eq!(moved.skipcol, 3);
            assert!(!moved.wrap);
            assert_eq!(moved.cx, 9);
            assert_eq!(moved.cy, 2);
            assert_eq!(moved.cursor_goal, CursorGoal::DisplayCol(11));
            assert_eq!(moved.vx, 5);
            assert!(moved.active);

            match direction {
                Direction::Left => {
                    assert_eq!(moved.position, Point::new(0, 0));
                    assert_eq!(moved.size, (39, 24));
                }
                Direction::Right => {
                    assert_eq!(moved.position, Point::new(40, 0));
                    assert_eq!(moved.size, (40, 24));
                }
                Direction::Up => {
                    assert_eq!(moved.position, Point::new(0, 0));
                    assert_eq!(moved.size, (80, 11));
                }
                Direction::Down => {
                    assert_eq!(moved.position, Point::new(0, 12));
                    assert_eq!(moved.size, (80, 12));
                }
            }

            let mut remaining_ids = manager
                .windows()
                .into_iter()
                .map(|window| window.id)
                .collect::<Vec<_>>();
            let mut expected_ids = original_ids;
            remaining_ids.sort_unstable();
            expected_ids.sort_unstable();
            assert_eq!(remaining_ids, expected_ids);
            assert_eq!(manager.window_count(), 4);
            assert!(contains_split_ratio(&manager.root, 0.3));
            assert_eq!(
                manager.window_index(original_id),
                Some(manager.active_window_id())
            );
        }
    }

    #[test]
    fn moving_a_single_window_to_any_edge_is_a_no_op() {
        for direction in [
            Direction::Left,
            Direction::Right,
            Direction::Up,
            Direction::Down,
        ] {
            let mut manager = WindowManager::new(0, (80, 26));
            let before = manager.snapshot();

            assert!(manager.move_window_to_edge(direction).is_none());
            assert_eq!(manager.snapshot(), before);
        }
    }

    #[test]
    fn moving_a_window_already_at_the_full_edge_is_a_no_op() {
        for direction in [
            Direction::Left,
            Direction::Right,
            Direction::Up,
            Direction::Down,
        ] {
            let mut manager = nested_window_manager();
            assert!(manager.move_window_to_edge(direction).is_some());
            let before = manager.snapshot();

            assert!(manager.move_window_to_edge(direction).is_none());
            assert_eq!(manager.snapshot(), before);
        }
    }

    #[test]
    fn move_window_to_edge_preserves_nonzero_layout_origin() {
        let mut manager = nested_window_manager();
        manager.resize_with_origin(Point::new(20, 2), (60, 28));

        assert!(manager.move_window_to_edge(Direction::Left).is_some());

        let moved = manager.active_window().unwrap();
        assert_eq!(moved.position, Point::new(20, 2));
        assert_eq!(moved.size, (29, 26));
        assert!(manager.windows().into_iter().all(|window| {
            window.position.x >= 20
                && window.position.x + window.size.0 <= 80
                && window.position.y >= 2
                && window.position.y + window.size.1 <= 28
        }));
    }

    #[test]
    fn moved_window_layout_round_trips_through_snapshot() {
        let mut manager = nested_window_manager();
        manager.active_window_mut().unwrap().vtop = 12;
        manager.move_window_to_edge(Direction::Right).unwrap();
        let snapshot = manager.snapshot();
        let buffer_map = HashMap::from([(0, 0), (1, 1), (2, 2), (3, 3)]);

        let restored = WindowManager::from_snapshot(&snapshot, (80, 26), &buffer_map).unwrap();

        assert_eq!(restored.snapshot(), snapshot);
        assert_eq!(restored.active_window().unwrap().buffer_index, 3);
        assert_eq!(restored.active_window().unwrap().vtop, 12);
        assert!(contains_split_ratio(&restored.root, 0.3));
    }

    #[test]
    fn moving_windows_in_a_tiny_layout_does_not_panic() {
        let mut manager = WindowManager::new(0, (2, 3));
        manager.split_vertical(1).unwrap();

        assert!(manager.move_window_to_edge(Direction::Up).is_some());
        assert_eq!(manager.window_count(), 2);
        assert!(manager.active_window().unwrap().active);
    }
}
