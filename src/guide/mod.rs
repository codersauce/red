//! Talking to the editor itself. The reasons behind the design are in
//! `docs/adr/0015-flare.md`.
//!
//! - [`sight`]: what the assistant sees, and what it is told once.
//! - [`reach`]: the commands it may run, all from the Alt-x table.
//! - [`script`]: the text it streams back, parsed into steps as lines arrive.
//! - [`voice`]: the small, tool-free model session behind it.
//!
//! The layer is `ui::guide`, the arrows are `ui::guide_arrows`, and their light is
//! `ui::guide_light`. `editor::guide` connects all of it to the editor:
//!
//! - `requests`: a question, the steps of its answer in order, and handing over.
//! - `commands`: runs one step and judges what came of it.
//! - `consent`: steps that wait for the user's word, the question and the answer.
//! - `places`: goes to lines and definitions, and knows which places are still certain.
//! - `late`: results that come after their step.
//! - `undo`: what a request changed, and the way back.
//! - `sight`: what [`sight`] gets to know of the editor.
//! - `keys`: which keys the layer takes, and where the keyboard goes.
//! - `drawing` and `motion`: the layer, its arrows and the light in a frame.

pub(crate) mod reach;
pub(crate) mod script;
pub(crate) mod sight;
pub(crate) mod voice;

pub(crate) use crate::ui::guide::{KEY, NAME};
