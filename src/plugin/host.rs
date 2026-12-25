//! Typed requests and snapshots exchanged with the editor owner.
//!
//! Runtime instances enqueue effects and consume snapshots. The editor decides
//! when to execute an effect and which live state to capture.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{cell::RefCell, path::PathBuf, sync::Arc};

use crate::{
    action::Action,
    dispatcher::Dispatcher,
    lsp::Range,
    plugin::{self, RequestId},
    plugin_contract::dialogs::{
        ComposerHandle, LegacyPickerOptions, PickerHandle, PickerItem, PickerOptions, PickerPreview,
    },
    theme::Style,
    window::WindowManagerSnapshot,
};

#[derive(Debug, Deserialize)]
pub struct WorkspaceSearchOptions {
    #[serde(flatten)]
    pub query: red_workspace_search::Query,
    #[serde(default)]
    pub(crate) generation: i64,
    #[serde(default = "preview_default")]
    pub(crate) preview: bool,
}

fn preview_default() -> bool {
    true
}

// Keep performance labels allocation-free and in sync with the request vocabulary.
macro_rules! named_requests {
    ($(#[$meta:meta])* pub enum $name:ident {
        $($(#[$doc:meta])* $variant:ident $(($($args:tt)*))? $({$($fields:tt)*})?,)*
    }) => {
        $(#[$meta])*
        pub enum $name {
            $($(#[$doc])* $variant $(($($args)*))? $({$($fields)*})?,)*
        }

        impl $name {
            pub(crate) fn label(&self) -> &'static str {
                match self {
                    $(Self::$variant { .. } => stringify!($variant),)*
                }
            }
        }
    };
}

named_requests! {
    /// Effect requested by the Husk runtime for the editor owner to apply.
    ///
    /// This enum is the typed Rust side of the plugin host contract. The runtime
    /// may construct requests, but only the editor event loop mutates buffers,
    /// windows, UI resources, agent state, LSP state, or the filesystem.
    pub enum PluginRequest {
        Action(Action),
        AgentModelRequest {
            request_id: RequestId,
            request: crate::agent_backend::types::ModelQuery,
        },
        AgentSessionRequest {
            request_id: RequestId,
            request: crate::agent_backend::types::SessionQuery,
        },
        AgentSessionPreview {
            request_id: RequestId,
            request: crate::agent_backend::types::SessionPreviewRequest,
        },
        SetTextPanelHeaderDetail {
            id: String,
            detail: Option<plugin::TextPanelHeaderDetail>,
        },
        AgentNewSession {
            cwd: PathBuf,
        },
        AgentResumeSession {
            cwd: PathBuf,
            session_id: String,
        },
        AgentSwitchSession {
            cwd: PathBuf,
            session_id: String,
            resume: bool,
        },
        AgentPrompt {
            session_id: String,
            text: String,
        },
        AgentPromptWithContext {
            session_id: String,
            text: String,
            uri: String,
            context: String,
        },
        AgentCancel {
            session_id: String,
        },
        /// Agent pane intent: send a message, starting or queueing as needed.
        AgentSubmit {
            text: String,
            transcript: String,
        },
        /// Agent pane intent: stop the running turn.
        AgentStop,
        /// Agent pane intent: resume follow-ups held after a stop or failure.
        AgentSendQueued {
            transcript: String,
        },
        /// Agent pane intent: drop follow-ups that were not sent.
        AgentDiscardQueued,
        /// Agent pane intent: forget the thread and optionally start a new one.
        AgentReset {
            start: bool,
        },
        /// Agent pane intent: the pane opened, so resume a saved thread now.
        AgentPrepare,
        /// Agent pane intent: what to do about a turn Codex stopped in the middle of
        /// (`retry`, `continue`, or `dismiss`).
        AgentResolveInterruption {
            choice: String,
            transcript: String,
        },
        AgentCloseSession {
            session_id: String,
        },
        AgentArchiveSession {
            session_id: String,
        },
        GenerateCommitMessage {
            request_id: RequestId,
            cwd: PathBuf,
            branch: String,
            staged_diff: String,
            recent_commits: String,
        },
        AgentForgetSession {
            session_id: String,
        },
        AgentPermissionResponse {
            request_id: String,
            option_id: Option<String>,
        },
        EditHistory {
            request_id: RequestId,
            /// `"workspace"` covers every open file; anything else the active buffer.
            scope: Option<String>,
        },
        EditorInfo(RequestId),
        OpenPicker(Option<String>, Option<i32>, Vec<Value>),
        OpenLivePicker(Option<String>, Option<i32>, Vec<Value>, LegacyPickerOptions),
        OpenLocation {
            location: plugin::PluginLocation,
            target: plugin::OpenLocationTarget,
        },
        OpenAgentComposer {
            owner: String,
            title: Option<String>,
            id: i32,
            query: String,
            history: Vec<String>,
        },
        OpenCallbackComposer {
            owner: String,
            handle: ComposerHandle,
            title: Option<String>,
            query: String,
            history: Vec<String>,
        },
        OpenCallbackInput {
            owner: String,
            handle: ComposerHandle,
            title: String,
            initial: String,
        },
        OpenDynamicPicker {
            title: Option<String>,
            id: i32,
            items: Vec<PickerItem>,
            options: PickerOptions,
        },
        OpenCallbackPicker {
            owner: String,
            handle: PickerHandle,
            title: Option<String>,
            items: Vec<PickerItem>,
            options: PickerOptions,
        },
        OpenCallbackConfirmation {
            owner: String,
            handle: PickerHandle,
            title: String,
            message: String,
            options: crate::ui::ConfirmationOptions,
        },
        UpdatePickerItems {
            id: i32,
            items: Vec<PickerItem>,
        },
        UpdatePickerQuery {
            id: i32,
            query: String,
        },
        UpdatePickerSelection {
            id: i32,
            selection: String,
        },
        UpdatePickerStatus {
            id: i32,
            status: Option<String>,
        },
        UpdatePickerBadges {
            id: i32,
            badges: Vec<String>,
        },
        UpdatePickerBusy {
            id: i32,
            busy: bool,
        },
        UpdatePickerPreview {
            id: i32,
            preview: Option<PickerPreview>,
        },
        ClosePicker {
            id: i32,
        },
        CloseComposer(ComposerHandle),
        /// The registry stopped `plugin` for the session; tell the user and close
        /// the dialogs whose callbacks it can no longer answer.
        PluginQuarantined {
            plugin: String,
            stage: String,
            path: String,
            diagnostic: String,
            pickers: Vec<PickerHandle>,
            composers: Vec<ComposerHandle>,
        },
        /// A `request` result did not fit in `plugin`'s free heap, so its callback
        /// was skipped instead of failing inside the plugin.
        PluginResultDropped {
            plugin: String,
            request: String,
            needed: usize,
            available: usize,
        },
        BufferInsert {
            x: usize,
            y: usize,
            text: String,
        },
        BufferDelete {
            x: usize,
            y: usize,
            length: usize,
        },
        BufferReplace {
            x: usize,
            y: usize,
            length: usize,
            text: String,
        },
        GetCursorPosition {
            request_id: RequestId,
        },
        SetCursorPosition {
            x: usize,
            y: usize,
            jump: bool,
        },
        GetCursorDisplayColumn {
            request_id: RequestId,
        },
        SetCursorDisplayColumn {
            column: usize,
            y: usize,
        },
        GetBufferText {
            request_id: RequestId,
            start_line: Option<usize>,
            end_line: Option<usize>,
        },
        GetSelection {
            request_id: RequestId,
        },
        GetAgentContext {
            request_id: RequestId,
        },
        OpenScratchBuffer {
            request_id: RequestId,
            plugin: String,
            name: String,
            text: String,
            syntax: Option<String>,
            submit_command: Option<String>,
            cancel_command: Option<String>,
        },
        OpenReadonlySplit {
            request_id: RequestId,
            key: String,
            name: String,
            text: String,
            line: usize,
            syntax: Option<String>,
            side: Option<String>,
        },
        CloseScratchBuffer {
            plugin: String,
            buffer_index: usize,
        },
        GetViewportLayout {
            request_id: RequestId,
        },
        GetWindows {
            request_id: RequestId,
        },
        InlayHints {
            request_id: RequestId,
            range: Option<Range>,
        },
        SetDecorations {
            namespace: String,
            decorations: Vec<plugin::Decoration>,
        },
        ClearDecorations {
            namespace: String,
        },
        SetGutterSigns {
            namespace: String,
            signs: Vec<plugin::GutterSign>,
        },
        ClearGutterSigns {
            namespace: String,
        },
        GetConfig {
            request_id: RequestId,
            key: Option<String>,
        },
        GetPluginStorage {
            plugin: String,
            key: String,
            request_id: RequestId,
        },
        SetPluginStorage {
            plugin: String,
            key: String,
            value: serde_json::Value,
        },
        GetEditorState {
            request_id: RequestId,
        },
        RestoreEditorState {
            request_id: RequestId,
            snapshot: EditorStateSnapshot,
        },
        DocumentSymbols {
            request_id: RequestId,
            buffer_index: Option<usize>,
        },
        ResolveThemeStyle {
            request_id: RequestId,
            spec: crate::theme::ThemeStyleSpec,
        },
        ListRuntimeAssets {
            kind: crate::assets::RuntimeAssetKind,
            request_id: RequestId,
        },
        WorkspaceSymbols {
            request_id: RequestId,
            query: String,
        },
        References {
            request_id: RequestId,
            include_declaration: bool,
        },
        GetTextDisplayWidth {
            request_id: RequestId,
            text: String,
        },
        CharIndexToDisplayColumn {
            request_id: RequestId,
            x: usize,
            y: usize,
        },
        DisplayColumnToCharIndex {
            request_id: RequestId,
            column: usize,
            y: usize,
        },
        IntervalCallback {
            interval_id: String,
        },
        TimeoutCallback {
            timer_id: String,
        },
        CreateOverlay {
            id: String,
            config: plugin::OverlayConfig,
        },
        UpdateOverlay {
            id: String,
            lines: Vec<(String, Style)>,
        },
        UpdateOverlayBusy {
            id: String,
            busy: bool,
        },
        RemoveOverlay {
            id: String,
        },
        CreatePanel {
            id: String,
            config: plugin::PanelConfig,
        },
        UpdatePanel {
            id: String,
            rows: Vec<plugin::PanelRow>,
        },
        UpdateTreePanel {
            id: String,
            model: plugin::TreePanelModel,
        },
        OpenPanelSearch {
            id: String,
            initial: String,
            prefix: String,
        },
        UpdatePanelSearch {
            id: String,
            status: String,
        },
        KeepPanelSearch {
            id: String,
        },
        ClosePanelSearch {
            id: String,
        },
        InvalidateWorkspacePaths {
            path: String,
        },
        CreateTextPanel {
            id: String,
            config: plugin::PanelConfig,
        },
        UpdateTextPanel {
            id: String,
            blocks: Vec<plugin::TextPanelBlock>,
        },
        SetTextPanelActions {
            id: String,
            actions: Vec<plugin::TextPanelHeaderAction>,
        },
        AppendTextPanel {
            id: String,
            block_id: String,
            delta: String,
        },
        FocusTextPanelComposer {
            id: String,
        },
        SetTextPanelComposerState {
            id: String,
            enabled: bool,
            status: Option<String>,
        },
        EnterTextPanelContext {
            id: String,
            placeholder: String,
            options: plugin::TextPanelContextOptions,
        },
        ExitTextPanelContext {
            id: String,
        },
        SetTextPanelPreview {
            id: String,
            preview: Option<plugin::TextPanelPreview>,
        },
        SetTextPanelComposerHistory {
            id: String,
            history: Vec<String>,
        },
        SetTextPanelStatus {
            id: String,
            status: Option<plugin::TextPanelStatus>,
        },
        ClearTextPanelComposer {
            id: String,
        },
        SelectPanelRow {
            id: String,
            row_id: String,
        },
        FocusPanel {
            id: String,
        },
        RestorePanelFocus {
            id: String,
        },
        FocusEditor,
        SetPanelVisible {
            id: String,
            visible: bool,
        },
        ClosePanel {
            id: String,
        },
        OpenWorkspace {
            id: String,
            config: plugin::WorkspaceConfig,
        },
        UpdateWorkspace {
            id: String,
            model: plugin::WorkspaceModel,
        },
        CloseWorkspace {
            id: String,
        },
        CreateWindowBar {
            id: String,
            config: plugin::WindowBarConfig,
        },
        UpdateWindowBar {
            id: String,
            window_id: u64,
            segments: Vec<plugin::WindowBarSegment>,
        },
        CloseWindowBar {
            id: String,
            window_id: Option<u64>,
        },
        ListDirectory {
            path: String,
            request_id: RequestId,
        },
        DirectoryListed {
            request_id: RequestId,
            payload: Value,
        },
        SearchWorkspacePaths {
            path: String,
            query: String,
            directories_only: bool,
            request_id: RequestId,
        },
        WorkspacePathsSearched {
            request_id: RequestId,
            payload: Value,
        },
        SearchWorkspaceContent {
            options: WorkspaceSearchOptions,
            request_id: RequestId,
        },
        WorkspaceSearchFirstMatch {
            request_id: RequestId,
            item: Value,
        },
        WorkspaceContentSearched {
            request_id: RequestId,
            payload: Value,
        },
        CancelWorkspaceSearch {
            request_id: RequestId,
        },
        GetGitStatus {
            path: String,
            request_id: RequestId,
        },
        GitStatusLoaded {
            request_id: RequestId,
            payload: Value,
        },
        CancelGitStatus {
            request_id: RequestId,
        },
        SetPanelStatus {
            id: String,
            status: String,
        },
        FileOperation {
            operation: Value,
            request_id: RequestId,
        },
        WatchDirectory {
            path: String,
            watch_id: i32,
            recursive: bool,
            interval_ms: u64,
        },
        UnwatchDirectory {
            watch_id: i32,
        },
        CompanionCall {
            owner: String,
            method: String,
            params: Value,
            timeout_ms: Option<u64>,
            request_id: RequestId,
        },
        /// The plugin was unloaded or replaced, so its companion has to stop.
        CompanionStop {
            owner: String,
        },
        DocumentSnapshot {
            path: Option<String>,
            request_id: RequestId,
        },
        DocumentApply {
            owner: String,
            path: Option<String>,
            expected_revision: u64,
            label: String,
            edits: Vec<plugin::DocumentEdit>,
            request_id: RequestId,
        },
        DocumentUndo {
            owner: String,
            path: Option<String>,
            transaction_id: String,
            request_id: RequestId,
        },
    }
}

#[allow(unused)]
/// JSON-compatible result returned to a synchronous plugin request.
pub struct PluginResponse(serde_json::Value);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
/// Versioned editor snapshot exposed to Husk plugin lifecycle hooks.
pub struct EditorStateSnapshot {
    /// Snapshot schema version.
    pub version: u32,
    /// Editor working directory.
    pub cwd: String,
    /// Unix epoch capture time in milliseconds.
    #[serde(alias = "savedAt")]
    pub saved_at: u64,
    /// Open-buffer summaries in editor index order.
    pub buffers: Vec<BufferStateSnapshot>,
    /// Active buffer index.
    #[serde(alias = "currentBufferIndex")]
    pub current_buffer_index: usize,
    /// Split layout and per-window viewport state.
    #[serde(alias = "windowLayout")]
    pub window_layout: WindowManagerSnapshot,
    /// Stable plugin panes and editor-owned interaction state.
    #[serde(default)]
    pub panels: plugin::PanelManagerSnapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
/// Plugin-visible summary of one open buffer.
pub struct BufferStateSnapshot {
    /// Editor buffer index.
    pub index: usize,
    /// Buffer display path.
    pub path: String,
    /// Whether in-memory text differs from saved state.
    pub dirty: bool,
    /// Current grapheme cursor position.
    pub cursor: CursorStateSnapshot,
    /// First buffer line visible in the active viewport.
    #[serde(alias = "viewportTop")]
    pub viewport_top: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
/// Plugin-visible grapheme cursor coordinate.
pub struct CursorStateSnapshot {
    /// Zero-based grapheme column.
    pub x: usize,
    /// Zero-based line.
    pub y: usize,
}

thread_local! {
    static CURRENT_ACTION_DISPATCHER: RefCell<Option<Arc<Dispatcher<PluginRequest, PluginResponse>>>> =
        const { RefCell::new(None) };
}

/// Compatibility facade for tests and external harnesses that inject plugin requests.
///
/// Production request ownership lives on [`super::Runtime`]. The facade is thread-scoped so
/// independently running tests cannot drain or enqueue requests for another runtime.
#[doc(hidden)]
pub struct ActionDispatcher;

#[doc(hidden)]
pub static ACTION_DISPATCHER: ActionDispatcher = ActionDispatcher;

impl ActionDispatcher {
    pub(crate) fn bind(&self, dispatcher: Arc<Dispatcher<PluginRequest, PluginResponse>>) {
        CURRENT_ACTION_DISPATCHER.with(|current| {
            *current.borrow_mut() = Some(dispatcher);
        });
    }

    fn with_dispatcher<T>(
        &self,
        callback: impl FnOnce(&Dispatcher<PluginRequest, PluginResponse>) -> T,
    ) -> T {
        CURRENT_ACTION_DISPATCHER.with(|current| {
            let mut current = current.borrow_mut();
            let dispatcher = current.get_or_insert_with(|| Arc::new(Dispatcher::new()));
            callback(dispatcher)
        })
    }

    pub fn send_request(&self, request: PluginRequest) {
        self.with_dispatcher(|dispatcher| dispatcher.send_request(request));
    }

    pub fn recv_request(&self) -> PluginRequest {
        self.with_dispatcher(Dispatcher::recv_request)
    }

    pub fn try_recv_request(&self) -> Option<PluginRequest> {
        self.with_dispatcher(Dispatcher::try_recv_request)
    }
}

/// Keep equality and serialization on the same fields. A viewport row may
/// be shared with the preceding snapshot only when all of these match.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ViewportRow {
    pub screen_row: usize,
    pub line: usize,
    pub start_col: usize,
    pub end_col: usize,
    pub start_grapheme: usize,
    pub end_grapheme: usize,
    pub first_segment: bool,
    pub indent_width: usize,
    pub visual_offset: usize,
    pub text: String,
}

/// Cursor coordinates published by the editor in window and viewport snapshots.
#[derive(serde::Serialize)]
pub(crate) struct PluginCursor {
    pub x: usize,
    pub y: usize,
    pub lsp_character: usize,
}

impl PluginCursor {
    pub fn viewport(&self, row: usize) -> serde_json::Value {
        let mut cursor = serde_json::json!(self);
        cursor["screen_row"] = row.into();
        cursor
    }

    pub fn lsp_position(&self) -> serde_json::Value {
        serde_json::json!({"line":self.y,"character":self.lsp_character})
    }
}
