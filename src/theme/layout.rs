//! Serializable icon and statusline layout choices used in preferences and live preview.

use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct PickerIconsConfig {
    pub style: PickerIconStyle,
    pub color: bool,
}

impl Default for PickerIconsConfig {
    fn default() -> Self {
        Self {
            style: PickerIconStyle::NerdFont,
            color: true,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PickerIconStyle {
    Unicode,
    #[default]
    NerdFont,
    Ascii,
    None,
}

/// Configurable status-line layout.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct StatuslineConfig {
    /// Sections rendered from the left edge toward the center.
    #[serde(default = "default_statusline_left")]
    pub left: Vec<StatuslineSection>,
    /// Sections rendered from the right edge toward the center.
    #[serde(default = "default_statusline_right")]
    pub right: Vec<StatuslineSection>,
    /// Icon style shared by Git and syntax sections.
    #[serde(default)]
    pub icons: PickerIconsConfig,
}

impl Default for StatuslineConfig {
    fn default() -> Self {
        Self {
            left: default_statusline_left(),
            right: default_statusline_right(),
            icons: PickerIconsConfig::default(),
        }
    }
}

fn default_statusline_left() -> Vec<StatuslineSection> {
    vec![
        StatuslineSection::Mode,
        StatuslineSection::Diagnostics,
        StatuslineSection::GitBranch,
        StatuslineSection::Filename,
    ]
}

fn default_statusline_right() -> Vec<StatuslineSection> {
    vec![
        StatuslineSection::Position,
        StatuslineSection::Syntax,
        StatuslineSection::AgentActivity,
    ]
}

/// A piece of editor context that can be placed on either status-line side.
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StatuslineSection {
    Mode,
    GitBranch,
    Filename,
    Syntax,
    Position,
    Diagnostics,
    GitChanges,
    LspStatus,
    CurrentSymbol,
    Selection,
    Recording,
    SearchMatches,
    Indentation,
    Encoding,
    LineEndings,
    ReadOnly,
    Modified,
    Workspace,
    RelativePath,
    BufferIndex,
    WindowIndex,
    FileSize,
    AgentActivity,
    Formatter,
    Clock,
}

impl StatuslineSection {
    pub const ALL: [Self; 25] = [
        Self::Mode,
        Self::GitBranch,
        Self::Filename,
        Self::Syntax,
        Self::Position,
        Self::Diagnostics,
        Self::GitChanges,
        Self::LspStatus,
        Self::CurrentSymbol,
        Self::Selection,
        Self::Recording,
        Self::SearchMatches,
        Self::Indentation,
        Self::Encoding,
        Self::LineEndings,
        Self::ReadOnly,
        Self::Modified,
        Self::Workspace,
        Self::RelativePath,
        Self::BufferIndex,
        Self::WindowIndex,
        Self::FileSize,
        Self::AgentActivity,
        Self::Formatter,
        Self::Clock,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mode => "mode",
            Self::GitBranch => "git_branch",
            Self::Filename => "filename",
            Self::Syntax => "syntax",
            Self::Position => "position",
            Self::Diagnostics => "diagnostics",
            Self::GitChanges => "git_changes",
            Self::LspStatus => "lsp_status",
            Self::CurrentSymbol => "current_symbol",
            Self::Selection => "selection",
            Self::Recording => "recording",
            Self::SearchMatches => "search_matches",
            Self::Indentation => "indentation",
            Self::Encoding => "encoding",
            Self::LineEndings => "line_endings",
            Self::ReadOnly => "read_only",
            Self::Modified => "modified",
            Self::Workspace => "workspace",
            Self::RelativePath => "relative_path",
            Self::BufferIndex => "buffer_index",
            Self::WindowIndex => "window_index",
            Self::FileSize => "file_size",
            Self::AgentActivity => "agent_activity",
            Self::Formatter => "formatter",
            Self::Clock => "clock",
        }
    }

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Mode => "Mode",
            Self::GitBranch => "Git branch",
            Self::Filename => "Filename",
            Self::Syntax => "Syntax",
            Self::Position => "Cursor position",
            Self::Diagnostics => "Diagnostics",
            Self::GitChanges => "Git changes",
            Self::LspStatus => "LSP status",
            Self::CurrentSymbol => "Current symbol",
            Self::Selection => "Selection",
            Self::Recording => "Macro recording",
            Self::SearchMatches => "Search matches",
            Self::Indentation => "Indentation",
            Self::Encoding => "Encoding",
            Self::LineEndings => "Line endings",
            Self::ReadOnly => "Read-only",
            Self::Modified => "Modified",
            Self::Workspace => "Workspace",
            Self::RelativePath => "Relative path",
            Self::BufferIndex => "Buffer index",
            Self::WindowIndex => "Window index",
            Self::FileSize => "File size",
            Self::AgentActivity => "Agent activity",
            Self::Formatter => "Formatter",
            Self::Clock => "Clock",
        }
    }
}
