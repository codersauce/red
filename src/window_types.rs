//! Window identities shared by actions and the window manager.

use serde::{Deserialize, Serialize};

/// Session-stable identity for a window.
///
/// Unlike the tree-order indexes accepted by the existing `WindowManager` API,
/// this value does not change when another window is split or closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WindowId(pub u64);

/// Spatial direction used for window navigation, movement, and split resizing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Direction {
    /// Toward smaller terminal rows.
    Up,
    /// Toward larger terminal rows.
    Down,
    /// Toward smaller terminal columns.
    Left,
    /// Toward larger terminal columns.
    Right,
}
