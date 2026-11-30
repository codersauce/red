//! Values exchanged between editor actions, UI surfaces and plugin hosts.
//!
//! The registry manages resource lifetimes. These values identify a resource or
//! describe an operation independently of the live registry and its transports.

/// Host API version used for plugin compatibility checks.
pub const RED_HOST_API_VERSION: &str = "0.23.0";

pub(crate) mod catalog;
pub(crate) mod dialogs;
pub(crate) mod fixture;
pub(crate) mod host_api;
pub mod location;

use crate::buffer::BufferId;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelSide {
    #[default]
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
/// The source text to copy from a conversation turn.
pub enum TextPanelTurnPart {
    Prompt,
    Answer,
}

/// Identifies the exact unsent draft a replacement confirmation approved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextPanelDraftRevision {
    buffer_id: BufferId,
    revision: u64,
}

impl TextPanelDraftRevision {
    pub(crate) fn for_buffer(buffer: &crate::buffer::Buffer) -> Self {
        Self {
            buffer_id: buffer.id(),
            revision: buffer.revision(),
        }
    }
}
