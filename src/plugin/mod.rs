//! Versioned Lua and Husk plugin platform and plugin-owned editor presentation resources.
//!
//! The registry owns discovery, compatibility, status, activation, and hot reload.
//! [`Runtime`] owns plugin instances and implements the Rust side of the host boundary.
//! Feature modules model resources such as panels, overlays, gutter signs, decorations,
//! workspaces, window bars, and permitted child processes; the editor remains the sole
//! authority that applies their requested effects.
//!
//! `host_api.json` is the machine-readable compatibility contract. Rust request enums,
//! semantic declarations, and prose documentation must remain consistent with that
//! schema, but must not independently redefine its version.

mod api;
pub mod author;
pub mod catalog;
pub mod companion;
pub mod decoration;
pub mod document;
mod document_symbols;
pub(crate) mod filesystem;
pub mod gutter;
pub(crate) mod host;
pub use crate::plugin_contract::location;
mod metadata;
pub mod overlay;
pub mod package;
pub mod panel;
pub mod process;
/// Project settings for the embedded Husk language server.
pub fn language_host() -> husk_cli::LanguageHost {
    husk_cli::LanguageHost {
        select: registry::declared_profile,
        declarations: crate::assets::host_declarations,
    }
}

mod registry;
pub mod rpc;
mod runtime;
pub(crate) use runtime::lua::{compile_filetype_callback, module_root as lua_module_root};
#[cfg(test)]
pub(crate) use runtime::tests::load_git_runtime;
mod source;
pub mod timer_stats;
mod tree;
pub mod window_bar;
pub mod workspace;

pub use decoration::{Decoration, DecorationAnchor, DecorationManager};
pub use document::{DocumentEdit, DocumentSnapshot};
pub use gutter::{GutterSign, GutterSignManager};
pub use location::{LocationColumnEncoding, OpenLocationTarget, PluginLocation};
pub use metadata::PluginMetadata;
pub use overlay::{OverlayAlignment, OverlayConfig, OverlayManager, OverlayOverflow};
pub use panel::{
    PanelConfig, PanelManager, PanelManagerSnapshot, PanelRow, PanelRowKind, PanelSegment,
    PanelSessionSnapshot, PanelSide, PanelSnapshotKind, TextPanelBlock, TextPanelBlockFormat,
    TextPanelBlockKind, TextPanelComposerConfig, TextPanelComposerSnapshot,
    TextPanelContextOptions, TextPanelHeaderAction, TextPanelHeaderDetail, TextPanelPreview,
    TextPanelSessionSnapshot, TextPanelSnapshotFocus, TextPanelStatus,
};
pub(crate) use registry::{
    quarantine_reason, CommandExecution, PluginSessionState, PluginStatusRow, RpcCommandToken,
    RpcHost,
};
pub use registry::{PluginRegistry, PluginStatus, RED_HOST_API_VERSION};
pub use runtime::{
    CommandMetadata, CommandScope, ComposerHandle, PickerHandle, RegisteredPluginCommand,
    RequestId, Runtime,
};
pub use tree::{TreePanelChildren, TreePanelModel, TreePanelSpec};

pub use window_bar::{
    RenderedWindowBar, WindowBarConfig, WindowBarEdge, WindowBarHitRegion, WindowBarManager,
    WindowBarOverflow, WindowBarSegment, WindowBarSemanticStyle, WindowBarStyle,
};
pub use workspace::{
    DiffHighlightMode, WorkspaceConfig, WorkspaceDocument, WorkspaceDocumentLine, WorkspaceManager,
    WorkspaceModel, WorkspaceRow,
};
