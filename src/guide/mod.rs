//! Talking to the editor itself. The reasons behind the design are in
//! `docs/adr/0015-flare.md`.
//!
//! - [`sight`]: what the assistant sees, and what it is told once.
//! - [`reach`]: the commands it may run, all from the Alt-x table.
//! - [`script`]: the text it streams back, parsed into steps as lines arrive.
//! - [`voice`]: the small, tool-free model session behind it.
//!
//! The layer is `ui::guide`, the arrows are `ui::guide_arrows`, and
//! `editor::guide` connects them to the editor.

pub(crate) mod reach;
pub(crate) mod script;
pub(crate) mod sight;
pub(crate) mod voice;

pub(crate) use crate::ui::guide::{KEY, NAME};
