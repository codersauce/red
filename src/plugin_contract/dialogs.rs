//! Data passed between picker or composer producers, UI surfaces and their callbacks.

use ropey::Rope;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct PickerItem {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<PickerIcon>,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default)]
    pub data: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matches: Vec<[usize; 2]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub detail_matches: Vec<[usize; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<PickerPreview>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", untagged)]
pub enum PickerIcon {
    Text(String),
    Styled {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<String>,
    },
    Symbol {
        kind: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", untagged)]
pub enum PickerPreview {
    Text {
        text: String,
        #[serde(default)]
        language: Option<String>,
    },
    Location {
        path: String,
        #[serde(default)]
        line: Option<usize>,
        #[serde(default)]
        column: Option<usize>,
        /// UTF-8 byte ranges on the focused line.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        matches: Vec<[usize; 2]>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct PickerKeyAction {
    pub key: String,
    #[serde(alias = "id")]
    pub action: String,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct PickerOptions {
    #[serde(default)]
    pub external_filter: bool,
    #[serde(default)]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub initial_query: String,
    #[serde(default)]
    pub initial_selection: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    /// Short labels for active filters, drawn at the start of the footer divider.
    #[serde(default)]
    pub badges: Vec<String>,
    #[serde(default)]
    pub busy: bool,
    #[serde(default)]
    pub actions: Vec<PickerKeyAction>,
    #[serde(default)]
    pub preview: Option<PickerPreview>,
    /// Reserve full labels before allocating aligned secondary columns.
    #[serde(default)]
    pub item_layout: PickerItemLayout,
    #[serde(default)]
    pub presentation: PickerPresentation,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct LegacyPickerOptions {
    #[serde(default)]
    pub initial_selection: Option<String>,
    #[serde(default)]
    pub presentation: PickerPresentation,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PickerItemLayout {
    #[default]
    Default,
    LabelFirst,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PickerPresentation {
    #[default]
    Default,
    Compact,
}

#[derive(Debug, Clone)]
pub enum PickerUpdate {
    Items(Vec<PickerItem>),
    /// Unsaved contents of open files, which location previews show instead of the files on disk.
    PreviewContents(HashMap<String, Rope>),
    Query(String),
    Selection(String),
    Status(Option<String>),
    Badges(Vec<String>),
    Busy(bool),
    Preview(Option<PickerPreview>),
}

/// Opaque host-generated identity for a callback-scoped picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PickerHandle(i32);

impl PickerHandle {
    #[must_use]
    pub const fn from_raw(value: i32) -> Self {
        Self(value)
    }

    #[must_use]
    pub const fn get(self) -> i32 {
        self.0
    }
}

/// Opaque host-generated identity for a callback-scoped composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ComposerHandle(i32);

impl ComposerHandle {
    #[must_use]
    pub const fn from_raw(value: i32) -> Self {
        Self(value)
    }

    #[must_use]
    pub const fn get(self) -> i32 {
        self.0
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum PickerCallbackKind {
    Selected,
    Cancelled,
    Changed,
    Query,
    Action,
}

impl PickerCallbackKind {
    pub(crate) const fn is_terminal(self) -> bool {
        matches!(self, Self::Selected | Self::Cancelled)
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub enum PickerCallback {
    Selected(PickerItem),
    Cancelled,
    Changed(PickerItem),
    Query(String),
    Action {
        action: String,
        item: Option<PickerItem>,
        query: String,
    },
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum ComposerCallbackKind {
    Submitted,
    Cancelled,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub enum ComposerCallback {
    Submitted(String),
    Cancelled,
}

impl ComposerCallback {
    pub(crate) const fn kind(&self) -> ComposerCallbackKind {
        match self {
            Self::Submitted(_) => ComposerCallbackKind::Submitted,
            Self::Cancelled => ComposerCallbackKind::Cancelled,
        }
    }
}

impl PickerCallback {
    pub(crate) const fn kind(&self) -> PickerCallbackKind {
        match self {
            Self::Selected(_) => PickerCallbackKind::Selected,
            Self::Cancelled => PickerCallbackKind::Cancelled,
            Self::Changed(_) => PickerCallbackKind::Changed,
            Self::Query(_) => PickerCallbackKind::Query,
            Self::Action { .. } => PickerCallbackKind::Action,
        }
    }
}
