//! Strict editor-tool contract shared by Red and agent dynamic tools.

pub(crate) mod command_rules;
pub(crate) mod dispatch;
pub(crate) mod presentation;
pub(crate) mod shell_line;
pub(crate) mod terminal;
pub(crate) mod terminal_gate;
pub(crate) mod tool_error;

use crate::agent_backend::ids::{SessionId, TurnId};
use crate::text_position::{utf16_byte_ranges, PositionError};
use crate::unicode_utils::edits::{CoincidentInsertions, Replacement, ResolvedTextEdits};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use async_trait::async_trait;
use tokio::{
    sync::{mpsc, oneshot},
    time::timeout,
};

#[async_trait]
/// Editor operations exposed to bounded agent dynamic tools.
pub trait ToolHost: Send + 'static {
    /// Reads authoritative visible contents for one session.
    async fn read_file(
        &mut self,
        session_id: &str,
        path: &str,
        start_line: usize,
        line_count: usize,
    ) -> anyhow::Result<Value>;
    /// Replaces complete contents through the editor and persists them.
    async fn write_file(
        &mut self,
        session_id: &str,
        path: &str,
        expected_revision: u64,
        content: String,
    ) -> anyhow::Result<Value>;
    /// Dispatches an editor-owned semantic tool request.
    async fn editor_tool(&mut self, request: EditorToolRequest) -> anyhow::Result<Value>;

    /// A second handle for calls that wait on a command, so that others can go ahead.
    fn detached(&self) -> Option<Box<dyn ToolHost>> {
        None
    }

    /// A queuing host must check the turn again before applying the call.
    async fn editor_tool_for_turn(
        &mut self,
        request: EditorToolRequest,
        _cancelled: Arc<AtomicBool>,
    ) -> anyhow::Result<Value> {
        match request.call {
            EditorToolCall::ReadFile {
                path,
                start_line,
                line_count,
            } => {
                self.read_file(request.session_id.as_str(), &path, start_line, line_count)
                    .await
            }
            EditorToolCall::WriteFile {
                path,
                expected_revision,
                content,
            } => {
                self.write_file(
                    request.session_id.as_str(),
                    &path,
                    expected_revision,
                    content,
                )
                .await
            }
            _ => self.editor_tool(request).await,
        }
    }
}

/// Maximum number of edits accepted in one atomic editor operation.
pub const MAX_EDITOR_EDITS: usize = 128;

/// Maximum number of source lines returned by one full-Agent file read.
pub const MAX_AGENT_READ_LINES: usize = 1_000;

/// Maximum source bytes returned by one full-Agent file read.
pub const MAX_AGENT_READ_BYTES: usize = 256 * 1024;

/// Default number of diagnostics returned by one LSP diagnostics page.
pub const DEFAULT_LSP_DIAGNOSTIC_LIMIT: usize = 100;

fn default_lsp_diagnostic_limit() -> usize {
    DEFAULT_LSP_DIAGNOSTIC_LIMIT
}

/// Maximum annotations accepted in one Agent tool call.
pub const MAX_AGENT_ANNOTATIONS_PER_CALL: usize = crate::inline_assist::MAX_COMMENTS;

/// One zero-based, inclusive source-line range rendered as an inline annotation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EditorAnnotationInput {
    /// Inclusive zero-based start line in the file.
    pub start_line: usize,
    /// Inclusive zero-based end line; defaults to `start_line`.
    #[serde(default)]
    pub end_line: Option<usize>,
    /// Plain-text annotation body.
    pub message: String,
}

impl EditorAnnotationInput {
    #[must_use]
    pub fn last_line(&self) -> usize {
        self.end_line.unwrap_or(self.start_line)
    }
}

/// A zero-based UTF-16 position, compatible with LSP coordinates.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditorPosition {
    /// Zero-based line.
    pub line: usize,
    /// Zero-based UTF-16 code-unit offset within the line.
    pub character: usize,
}

/// One half-open text replacement expressed in UTF-16 coordinates.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EditorTextEdit {
    /// Inclusive start position.
    pub start: EditorPosition,
    /// Exclusive end position.
    pub end: EditorPosition,
    /// Replacement UTF-8 text.
    pub new_text: String,
    /// Exact text the range must contain now. When present, a mismatch rejects
    /// the whole batch, so a miscounted line or column cannot replace the wrong
    /// code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_text: Option<String>,
}

/// Scope of a bounded diagnostic query; workspace means known reports, not a scan.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LspDiagnosticScope {
    File,
    OpenBuffers,
    Workspace,
}

/// A half-open UTF-16 range used to filter diagnostics in one file.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EditorLspRange {
    pub start: EditorPosition,
    pub end: EditorPosition,
}

/// The visual-selection mode requested by an agent.
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EditorSelectionKind {
    /// Characterwise visual selection.
    #[default]
    Character,
    /// Whole-line visual selection.
    Line,
    /// Rectangular visual-block selection.
    Block,
}

/// Safe, explicitly registered editor and LSP actions an agent may invoke.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EditorActionName {
    /// Request the active language server's definition target.
    GoToDefinition,
    /// Request hover information at the active cursor.
    Hover,
    /// Request fresh diagnostics for the active document.
    RefreshDiagnostics,
    /// Request signature help at the active cursor.
    SignatureHelp,
    /// Move backward in the editor jumplist.
    JumpBack,
    /// Move forward in the editor jumplist.
    JumpForward,
    /// Activate the next buffer.
    NextBuffer,
    /// Activate the previous buffer.
    PreviousBuffer,
    /// Select the next source annotation in the active buffer.
    NextAnnotation,
    /// Select the previous source annotation in the active buffer.
    PreviousAnnotation,
    /// Select the next annotation overlapping the current source location.
    NextOverlappingAnnotation,
    /// Select the previous annotation overlapping the current source location.
    PreviousOverlappingAnnotation,
}

/// Semantic operation executed by Red's editor owner task.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "tool", rename_all = "snake_case", deny_unknown_fields)]
pub enum EditorToolCall {
    /// A provider request. Never exposed as a model-callable editor tool.
    #[serde(skip)]
    ApproveNative {
        /// A question on the first line, then what else the user should know.
        message: String,
        /// Shown between the two, set apart from Red's own words.
        command: Option<String>,
        /// The answer also covers the same request later in the conversation.
        lasting: bool,
    },
    /// Run a command in a terminal of the conversation. The provider has already decided that
    /// it may run.
    RunInTerminal {
        command: String,
        /// Name of the terminal, which is opened the first time.
        #[serde(default)]
        terminal: Option<String>,
        /// Workspace directory; the root when absent.
        #[serde(default)]
        directory: Option<String>,
        #[serde(default)]
        wait_seconds: Option<u64>,
        /// The shell of the user's that the provider has read the command for. Never from
        /// the agent.
        #[serde(skip)]
        read_for: Option<String>,
    },
    /// Read the output of a command this conversation started.
    ReadTerminal {
        terminal: String,
        #[serde(default)]
        wait_seconds: Option<u64>,
        #[serde(default)]
        lines: Option<usize>,
    },
    /// Stop a command this conversation started.
    StopTerminal { terminal: String },
    /// Name the conversation's terminals and the user's own, without what they show.
    ListTerminals {},
    /// Ask the user to share a terminal of their own.
    RequestTerminal {
        terminal: String,
        access: terminal::TerminalAccess,
    },
    /// Read installed Lua SDK help, recipes or workflow guidance.
    PluginHelp { query: String },
    /// Validate a workspace Lua package in a disposable worker.
    PluginCheck {
        path: String,
        #[serde(default)]
        tests: bool,
    },
    /// List granted commands or call one against a read-only snapshot.
    PluginCommand {
        owner: Option<String>,
        command: Option<String>,
        args: Option<Value>,
    },
    /// Inspect routing and negotiated capabilities without moving editor focus.
    LspStatus { path: String },
    /// Read known diagnostics, optionally refreshing one already-open file.
    LspDiagnostics {
        scope: LspDiagnosticScope,
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        severity: Option<u8>,
        #[serde(default)]
        source: Option<String>,
        #[serde(default)]
        code: Option<String>,
        #[serde(default)]
        range: Option<EditorLspRange>,
        #[serde(default)]
        offset: usize,
        #[serde(default = "default_lsp_diagnostic_limit")]
        limit: usize,
        #[serde(default)]
        expected_generation: Option<u64>,
        #[serde(default)]
        refresh: bool,
        #[serde(default)]
        wait_ms: u64,
    },
    /// Check rename eligibility at a revision-checked UTF-16 position.
    LspPrepareRename {
        path: String,
        position: EditorPosition,
        expected_revision: u64,
    },
    /// Compute, validate, and retain a text-only rename without applying it.
    LspPreviewRename {
        path: String,
        position: EditorPosition,
        expected_revision: u64,
        new_name: String,
    },
    /// Apply a session-owned preview to buffers, without saving any files.
    LspApplyEdit { plan_id: String },
    /// Internal, request-bound read-only inspection for an inline provider.
    #[serde(skip)]
    InlineContext {
        request_id: String,
        call: crate::inline_context::InlineContextCall,
    },
    /// Read the authoritative visible contents of a workspace file.
    ReadFile {
        /// Workspace-relative or accepted absolute path.
        path: String,
        /// One-based first source line to return.
        start_line: usize,
        /// Maximum number of source lines to return.
        line_count: usize,
    },
    /// Replace a file with complete contents and persist it.
    WriteFile {
        /// Workspace-relative or accepted absolute path.
        path: String,
        /// Visible buffer revision returned by the preceding read.
        expected_revision: u64,
        /// Complete replacement contents.
        content: String,
    },
    /// Create workspace directories without changing an editor buffer.
    CreateDirectory {
        /// Workspace-relative or accepted absolute path. Missing parents are created.
        path: String,
    },
    /// Add source-linked annotations without changing file contents.
    AddAnnotations {
        /// Existing workspace file to annotate.
        path: String,
        /// Visible buffer revision returned by the preceding read.
        expected_revision: u64,
        /// Bounded, zero-based inclusive line ranges and messages.
        annotations: Vec<EditorAnnotationInput>,
    },
    /// Hide existing source annotations by their stable identifiers.
    DismissAnnotations {
        /// Annotation UUIDs returned by add or editor-state tools.
        annotation_ids: Vec<String>,
    },
    /// Read a bounded snapshot of active editor state.
    GetEditorState {},
    /// Open a workspace file and reveal a UTF-16 position.
    OpenFile {
        /// Workspace-relative or accepted absolute path.
        path: String,
        /// Zero-based destination line.
        #[serde(default)]
        line: usize,
        /// Zero-based UTF-16 destination offset.
        #[serde(default)]
        character: usize,
        /// Window placement requested for the file.
        #[serde(default)]
        target: EditorOpenTarget,
    },
    /// Open a file and create a visual selection.
    SelectText {
        /// Workspace file containing the selection.
        path: String,
        /// Inclusive UTF-16 selection start.
        start: EditorPosition,
        /// Exclusive UTF-16 selection end.
        end: EditorPosition,
        /// Requested visual selection mode.
        #[serde(default)]
        kind: EditorSelectionKind,
    },
    /// Apply atomic, revision-checked replacements and persist them.
    ApplyEdits {
        /// Workspace file to change.
        path: String,
        /// Visible buffer revision on which the edits were based.
        expected_revision: u64,
        /// Non-overlapping half-open UTF-16 replacements.
        edits: Vec<EditorTextEdit>,
    },
    /// Invoke one allow-listed non-mutating editor or LSP action.
    RunEditorAction {
        /// Registered safe action.
        action: EditorActionName,
    },
}

impl EditorToolCall {
    /// Parse an adapter tool name and its strict argument object.
    pub fn parse(name: &str, arguments: Value) -> anyhow::Result<Self> {
        let Value::Object(mut arguments) = arguments else {
            anyhow::bail!("editor tool arguments must be an object");
        };
        anyhow::ensure!(
            !arguments.contains_key("tool"),
            "editor tool arguments cannot override the tool name"
        );
        arguments.insert("tool".to_string(), Value::String(name.to_string()));
        serde_json::from_value(Value::Object(arguments))
            .map_err(|error| anyhow::anyhow!("invalid {name} arguments: {error}"))
    }

    #[must_use]
    /// Returns whether the call changes text.
    pub fn is_edit(&self) -> bool {
        matches!(
            self,
            Self::WriteFile { .. } | Self::ApplyEdits { .. } | Self::LspApplyEdit { .. }
        )
    }

    /// File writes may wait for the user to decide what happens to unsaved changes.
    pub fn may_wait_for_user(&self) -> bool {
        matches!(
            self,
            Self::ApproveNative { .. }
                | Self::WriteFile { .. }
                | Self::ApplyEdits { .. }
                | Self::RequestTerminal { .. }
        )
    }

    /// Calls about terminals, which can wait for a command without blocking others.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::RunInTerminal { .. }
                | Self::ReadTerminal { .. }
                | Self::StopTerminal { .. }
                | Self::ListTerminals {}
                | Self::RequestTerminal { .. }
        )
    }

    /// How long the editor may take to answer.
    fn response_timeout(&self) -> Duration {
        if self.may_wait_for_user() {
            USER_DECISION_TOOL_TIMEOUT
        } else if self.is_terminal() {
            terminal::MAX_WAIT + EDITOR_RESPONSE_TIMEOUT
        } else {
            EDITOR_RESPONSE_TIMEOUT
        }
    }

    /// LSP calls retain their response while the editor continues polling servers.
    pub fn is_lsp(&self) -> bool {
        matches!(
            self,
            Self::LspStatus { .. }
                | Self::LspDiagnostics { .. }
                | Self::LspPrepareRename { .. }
                | Self::LspPreviewRename { .. }
                | Self::LspApplyEdit { .. }
        )
    }

    #[must_use]
    /// Formats a bounded user-facing description of the in-progress call.
    pub fn activity_title(&self) -> String {
        match self {
            Self::ApproveNative { .. } => "Waiting for approval".to_string(),
            Self::RunInTerminal { command, .. } => {
                format!("$ {}", presentation::label(command, 80))
            }
            Self::ReadTerminal { .. } => "Reading a terminal".to_string(),
            Self::StopTerminal { .. } => "Stopping a command".to_string(),
            Self::ListTerminals {} => "Listing terminals".to_string(),
            Self::RequestTerminal { terminal, .. } => {
                format!("Asking for {}", presentation::label(terminal, 24))
            }
            Self::LspStatus { path } => format!("Inspecting language server for {path}"),
            Self::LspDiagnostics { .. } => "Reading language-server diagnostics".to_string(),
            Self::LspPrepareRename { path, .. } => format!("Checking rename in {path}"),
            Self::LspPreviewRename { path, .. } => format!("Previewing rename in {path}"),
            Self::LspApplyEdit { .. } => "Applying language-server rename (unsaved)".to_string(),
            Self::InlineContext { .. } => "Inspecting inline context".to_string(),
            Self::ReadFile { path, .. } => format!("Reading {path}"),
            Self::WriteFile { path, .. } => format!("Writing {path}"),
            Self::CreateDirectory { path } => format!("Creating {path}/"),
            Self::AddAnnotations {
                path, annotations, ..
            } => format!("Annotating {path} ({} comment(s))", annotations.len()),
            Self::DismissAnnotations { annotation_ids } => {
                format!("Dismissing {} annotation(s)", annotation_ids.len())
            }
            Self::GetEditorState {} => "Inspecting editor state".to_string(),
            Self::OpenFile { path, .. } => format!("Opening {path}"),
            Self::SelectText { path, .. } => format!("Selecting text in {path}"),
            Self::ApplyEdits { path, edits, .. } => {
                format!("Editing {path} ({} change(s))", edits.len())
            }
            Self::PluginHelp { query } => format!("Looking up Red plugin API {query}"),
            Self::PluginCheck { path, .. } => format!("Checking Red plugin {path}"),
            Self::PluginCommand {
                command: Some(name),
                ..
            } => format!("Running read-only plugin command {name}"),
            Self::PluginCommand { .. } => "Listing granted plugin commands".to_owned(),
            Self::RunEditorAction { action } => format!("Running editor action {action:?}"),
        }
    }
}

/// Destination used when opening a file from an editor tool.
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EditorOpenTarget {
    /// Reuse the active window.
    #[default]
    Current,
    /// Open in a horizontal split.
    Horizontal,
    /// Open in a vertical split.
    Vertical,
}

/// An editor-tool request from an agent session.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EditorToolRequest {
    /// Active agent session that owns the call.
    pub session_id: SessionId,
    /// The turn that issued the call; `None` for inline and commit-message
    /// conversations. Never on the wire.
    #[serde(skip)]
    pub turn: Option<TurnId>,
    /// Strictly parsed semantic operation.
    #[serde(flatten)]
    pub call: EditorToolCall,
}

const EDITOR_RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a file write may wait while the user decides what happens to unsaved
/// changes in its buffer.
pub const USER_DECISION_TOOL_TIMEOUT: Duration = Duration::from_secs(600);

/// Agent tool host that forwards all editor-aware reads and writes to Red's owner task.
#[derive(Debug, Clone)]
pub struct EditorToolHost {
    sender: mpsc::Sender<PendingEditorTool>,
}

impl EditorToolHost {
    #[must_use]
    pub fn new(sender: mpsc::Sender<PendingEditorTool>) -> Self {
        Self { sender }
    }

    async fn request(
        &self,
        request: EditorToolRequest,
        cancelled: Option<Arc<AtomicBool>>,
    ) -> anyhow::Result<Value> {
        let response_timeout = request.call.response_timeout();
        let (response_tx, response_rx) = oneshot::channel();
        timeout(
            Duration::from_secs(30),
            self.sender.send(PendingEditorTool {
                request,
                response: EditorToolReply {
                    sender: response_tx,
                    cancelled,
                },
            }),
        )
        .await
        .map_err(|_| anyhow::anyhow!("editor tool dispatcher is backpressured"))?
        .map_err(|_| anyhow::anyhow!("editor tool dispatcher stopped"))?;
        timeout(response_timeout, response_rx)
            .await
            .map_err(|_| anyhow::anyhow!("editor tool request timed out"))?
            .map_err(|_| anyhow::anyhow!("editor tool dispatcher dropped the response"))?
            .map_err(anyhow::Error::msg)
    }
}

#[async_trait]
impl ToolHost for EditorToolHost {
    async fn read_file(
        &mut self,
        session_id: &str,
        path: &str,
        start_line: usize,
        line_count: usize,
    ) -> anyhow::Result<Value> {
        self.editor_tool(EditorToolRequest {
            session_id: SessionId::from_raw(session_id.to_string()),
            turn: None,
            call: EditorToolCall::ReadFile {
                path: path.to_string(),
                start_line,
                line_count,
            },
        })
        .await
    }

    async fn write_file(
        &mut self,
        session_id: &str,
        path: &str,
        expected_revision: u64,
        content: String,
    ) -> anyhow::Result<Value> {
        self.editor_tool(EditorToolRequest {
            session_id: SessionId::from_raw(session_id.to_string()),
            turn: None,
            call: EditorToolCall::WriteFile {
                path: path.to_string(),
                expected_revision,
                content,
            },
        })
        .await
    }

    async fn editor_tool(&mut self, request: EditorToolRequest) -> anyhow::Result<Value> {
        self.request(request, None).await
    }

    fn detached(&self) -> Option<Box<dyn ToolHost>> {
        Some(Box::new(self.clone()))
    }

    async fn editor_tool_for_turn(
        &mut self,
        request: EditorToolRequest,
        cancelled: Arc<AtomicBool>,
    ) -> anyhow::Result<Value> {
        self.request(request, Some(cancelled)).await
    }
}

/// A tool is live only while its caller is waiting and its turn accepts work.
#[derive(Debug)]
pub struct EditorToolReply {
    sender: oneshot::Sender<Result<Value, String>>,
    cancelled: Option<Arc<AtomicBool>>,
}

impl From<oneshot::Sender<Result<Value, String>>> for EditorToolReply {
    fn from(sender: oneshot::Sender<Result<Value, String>>) -> Self {
        Self {
            sender,
            cancelled: None,
        }
    }
}

impl EditorToolReply {
    #[cfg(all(test, feature = "terminal"))]
    pub(crate) fn for_turn(
        sender: oneshot::Sender<Result<Value, String>>,
        cancelled: Arc<AtomicBool>,
    ) -> Self {
        Self {
            sender,
            cancelled: Some(cancelled),
        }
    }

    /// Checked after queueing, after user approval and before committing an edit.
    pub fn is_expired(&self) -> bool {
        self.sender.is_closed()
            || self
                .cancelled
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::Relaxed))
    }

    /// Wait for the caller to drop its reply channel.
    pub async fn closed(&mut self) {
        self.sender.closed().await;
    }

    /// Answer the worker waiting on this tool.
    pub fn send(self, result: Result<Value, String>) -> Result<(), Result<Value, String>> {
        self.sender.send(result)
    }
}

/// One bounded request waiting for the editor main loop to produce a result.
#[derive(Debug)]
pub struct PendingEditorTool {
    /// Request to execute on the editor owner task.
    pub request: EditorToolRequest,
    /// One-shot result channel back to the Codex worker.
    pub response: EditorToolReply,
}

/// Create the bounded editor-tool request channel owned by one editor instance.
#[must_use]
pub fn editor_tool_channel(
    capacity: usize,
) -> (
    mpsc::Sender<PendingEditorTool>,
    mpsc::Receiver<PendingEditorTool>,
) {
    mpsc::channel(capacity)
}

/// Return strict schemas for Codex dynamic editor tools.
#[must_use]
pub fn editor_tool_schemas(schema_key: &str) -> Vec<Value> {
    let position = json!({
        "type": "object",
        "properties": {
            "line": {"type": "integer", "minimum": 0},
            "character": {"type": "integer", "minimum": 0}
        },
        "required": ["line", "character"],
        "additionalProperties": false
    });
    let definitions = [
        (
            "get_editor_state",
            "Inspect the active editor file, cursor, selection, windows, diagnostics, and bounded context.",
            json!({"type": "object", "properties": {}, "required": [], "additionalProperties": false}),
        ),
        (
            "open_file",
            "Open a workspace file in the editor and reveal a zero-based UTF-16 location. This moves the user's view, so use it only when the user asks to see, open, or go to something; read_file reads code without disturbing them.",
            json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "line": {"type": "integer", "minimum": 0, "default": 0},
                    "character": {"type": "integer", "minimum": 0, "default": 0},
                    "target": {"type": "string", "enum": ["current", "horizontal", "vertical"], "default": "current"}
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        ),
        (
            "select_text",
            "Open a workspace file and create a visual selection using a half-open, zero-based UTF-16 range. This moves the user's view and selection, so use it only when the user asks to see or select something.",
            json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "start": position,
                    "end": position,
                    "kind": {"type": "string", "enum": ["character", "line", "block"], "default": "character"}
                },
                "required": ["path", "start", "end"],
                "additionalProperties": false
            }),
        ),
        (
            "apply_edits",
            "Atomically apply up to 128 non-overlapping, half-open text edits through Red and save the file, creating missing parent directories. Lines are zero-based file lines, one less than read_file's one-based numbers: the first line of a page is line start_line - 1. Characters are zero-based UTF-16 offsets within the line. Set old_text to the exact text currently in [start, end) (empty for an insertion). If any old_text differs, Red applies nothing and reports what the range contains.",
            json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "expected_revision": {"type": "integer", "minimum": 0},
                    "edits": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": MAX_EDITOR_EDITS,
                        "items": {
                            "type": "object",
                            "properties": {
                                "start": position,
                                "end": position,
                                "new_text": {"type": "string"},
                                "old_text": {"type": "string"}
                            },
                            "required": ["start", "end", "old_text", "new_text"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["path", "expected_revision", "edits"],
                "additionalProperties": false
            }),
        ),
        (
            "run_editor_action",
            "Run a safe editor or LSP action. This cannot invoke arbitrary commands, shell, save, quit, or live text mutations.",
            json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": [
                            "go_to_definition", "hover", "refresh_diagnostics", "signature_help",
                            "jump_back", "jump_forward", "next_buffer", "previous_buffer",
                            "next_annotation", "previous_annotation",
                            "next_overlapping_annotation", "previous_overlapping_annotation"
                        ]
                    }
                },
                "required": ["action"],
                "additionalProperties": false
            }),
        ),
        (
            "create_directory",
            "Create a directory and missing parents inside the workspace. Existing directories are accepted. Does not open or change a buffer.",
            json!({"type": "object", "properties": {"path": {"type": "string", "minLength": 1}}, "required": ["path"], "additionalProperties": false}),
        ),
        (
            "add_annotations",
            "Add source-linked annotation cards without changing file contents. Read the file first and use its current revision. Lines are zero-based and inclusive. Each returned annotation includes a stable ID and canonical href for linking to the card from Agent Markdown.",
            json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "expected_revision": {"type": "integer", "minimum": 0},
                    "annotations": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": MAX_AGENT_ANNOTATIONS_PER_CALL,
                        "items": {
                            "type": "object",
                            "properties": {
                                "start_line": {"type": "integer", "minimum": 0},
                                "end_line": {"type": "integer", "minimum": 0, "description": "Inclusive end; omit for one line."},
                                "message": {"type": "string", "minLength": 1, "maxLength": crate::inline_assist::MAX_COMMENT_BYTES}
                            },
                            "required": ["start_line", "message"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["path", "expected_revision", "annotations"],
                "additionalProperties": false
            }),
        ),
        (
            "dismiss_annotations",
            "Hide source annotation cards by stable ID. This never edits source or deletes retained conversations.",
            json!({
                "type": "object",
                "properties": {
                    "annotation_ids": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": MAX_AGENT_ANNOTATIONS_PER_CALL,
                        "items": {"type": "string", "format": "uuid"}
                    }
                },
                "required": ["annotation_ids"],
                "additionalProperties": false
            }),
        ),
    ];
    let mut tools = definitions
        .into_iter()
        .map(|(name, description, schema)| {
            let mut tool = Map::from_iter([
                ("type".to_string(), json!("function")),
                ("name".to_string(), json!(name)),
                ("description".to_string(), json!(description)),
            ]);
            tool.insert(schema_key.to_string(), schema);
            Value::Object(tool)
        })
        .collect::<Vec<_>>();
    let additional_tools = [
        ("lsp_status", "Inspect a file's language-server status and supported operations. Does not start a server. Use read_file first to open and synchronize a document.", json!({"path": {"type": "string"}}), vec!["path"]),
        ("lsp_diagnostics", "Read bounded diagnostics for a file, open buffers, or known workspace reports. Workspace results are not a complete project check. For refresh, scope must be file and read_file must have opened it. wait_ms (0..20000) waits for a new push-only report; it never saves. Continue using expected_generation; restart at offset 0 if it changes.", json!({
            "scope": {"type": "string", "enum": ["file", "open_buffers", "workspace"]},
            "path": {"type": ["string", "null"]},
            "severity": {"type": ["integer", "null"], "enum": [1, 2, 3, 4, null]},
            "source": {"type": ["string", "null"]}, "code": {"type": ["string", "null"]},
            "range": {"anyOf": [{"type": "null"}, {"type": "object", "properties": {"start": position, "end": position}, "required": ["start", "end"], "additionalProperties": false}]},
            "offset": {"type": "integer", "minimum": 0, "default": 0}, "limit": {"type": "integer", "minimum": 1, "maximum": 100, "default": DEFAULT_LSP_DIAGNOSTIC_LIMIT},
            "expected_generation": {"type": ["integer", "null"], "minimum": 0},
            "refresh": {"type": "boolean", "default": false}, "wait_ms": {"type": "integer", "minimum": 0, "maximum": 20000, "default": 0}
        }), vec!["scope"]),
        ("lsp_prepare_rename", "Check whether an already-read symbol can be renamed. Positions are zero-based UTF-16. An unsupported prepare operation does not necessarily mean rename is unsupported.", json!({"path": {"type": "string"}, "position": position, "expected_revision": {"type": "integer", "minimum": 0}}), vec!["path", "position", "expected_revision"]),
        ("lsp_preview_rename", "Preview a semantic rename across workspace files. Read the source first and pass its revision. Returns a bounded diff and a session-owned plan_id valid for 120 seconds while captured documents remain unchanged. Does not edit or save.", json!({"path": {"type": "string"}, "position": position, "expected_revision": {"type": "integer", "minimum": 0}, "new_name": {"type": "string", "minLength": 1, "maxLength": 256}}), vec!["path", "position", "expected_revision", "new_name"]),
        ("lsp_apply_edit", "Apply a previously returned rename plan once, after revalidating all targets. Updates visible buffers and undo history but NEVER saves files. Report unsaved changes to the user. Expired or stale plans require a new preview.", json!({"plan_id": {"type": "string"}}), vec!["plan_id"]),
        ("plugin_help","Discover Red's installed Lua API. Search by intent, symbol or Husk action. Use query 'skill author' or 'skill port' for a guide, or 'example picker' for a runnable example and test. Other examples include command, edit, debounce, model and agent.",json!({"query":{"type":"string","maxLength":128}}),vec!["query"]),
        ("plugin_check","Check a workspace Lua package or loose .lua file using editor contents. Set tests to true to exercise its red.test scenarios in a disposable editor. Returns source revisions.",json!({"path":{"type":"string"},"tests":{"type":"boolean"}}),vec!["path"]),
        ("plugin_command","With no arguments, list active read-only Lua commands granted in this editor. To invoke a command, provide its owner, command and typed args object. Runs a copy against a filtered snapshot.",json!({"owner":{"type":"string"},"command":{"type":"string"},"args":{"type":"object"}}),vec![]),
    ];
    for (name, description, properties, required) in additional_tools {
        let mut tool = json!({"type": "function", "name": name, "description": description});
        tool[schema_key] = json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false});
        tools.push(tool);
    }
    tools
}

/// Validate and atomically apply half-open UTF-16 edits to text.
pub fn apply_text_edits(contents: &str, edits: &[EditorTextEdit]) -> anyhow::Result<String> {
    anyhow::ensure!(!edits.is_empty(), "editor edit list cannot be empty");
    anyhow::ensure!(
        edits.len() <= MAX_EDITOR_EDITS,
        "editor edit list exceeds {MAX_EDITOR_EDITS} entries"
    );

    let ranges = utf16_byte_ranges(
        contents,
        edits
            .iter()
            .map(|edit| [edit.start, edit.end].map(|p| (p.line, p.character))),
    );
    let mut replacements = Vec::with_capacity(edits.len());
    for (index, (edit, [start, end])) in edits.iter().zip(ranges).enumerate() {
        anyhow::ensure!(
            !edit.new_text.contains('\0'),
            "editor edit text cannot contain NUL bytes"
        );
        let start = start.map_err(position_error)?;
        let end = end.map_err(position_error)?;
        anyhow::ensure!(start <= end, "editor edit end precedes its start");
        if let Some(expected) = &edit.old_text {
            let actual = &contents[start..end];
            if !same_text(actual, expected) {
                anyhow::bail!(
                    "edit {index} old_text does not match the text at {}:{}-{}:{} \
                     (zero-based lines); nothing was applied. That range contains: {}",
                    edit.start.line,
                    edit.start.character,
                    edit.end.line,
                    edit.end.character,
                    excerpt(actual),
                );
            }
        }
        replacements.push(Replacement {
            bytes: start..end,
            text: &edit.new_text,
        });
    }
    let batch = ResolvedTextEdits::prepare(contents, replacements, CoincidentInsertions::Reject)
        .ok_or_else(|| {
            anyhow::anyhow!("editor edits overlap or share an ambiguous insertion point")
        })?;
    Ok(batch.apply())
}

/// Compare range text, treating CRLF and LF line endings as equal.
fn same_text(actual: &str, expected: &str) -> bool {
    actual == expected || actual.replace("\r\n", "\n") == expected.replace("\r\n", "\n")
}

/// Quote a bounded prefix of mismatched range text for the agent.
fn excerpt(text: &str) -> String {
    const LIMIT: usize = 400;
    match text.char_indices().nth(LIMIT) {
        Some((cut, _)) => format!(
            "{:?}… ({} more characters)",
            &text[..cut],
            text[cut..].chars().count()
        ),
        None => format!("{text:?}"),
    }
}

/// Convert a zero-based UTF-16 position to a byte offset and reject split surrogates.
pub fn utf16_byte_offset(contents: &str, position: EditorPosition) -> anyhow::Result<usize> {
    crate::text_position::utf16_byte_offset(contents, position.line, position.character)
        .map_err(position_error)
}

fn position_error(error: PositionError) -> anyhow::Error {
    anyhow::anyhow!(match error {
        PositionError::MissingLine => "editor position line is out of bounds",
        PositionError::OutsideLine => "editor position character is out of bounds",
        PositionError::SplitSurrogate => "editor position splits a UTF-16 surrogate pair",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn position(line: usize, character: usize) -> EditorPosition {
        EditorPosition { line, character }
    }

    #[test]
    fn tool_schemas_are_strict_and_bounded() {
        for schema_key in ["parameters", "inputSchema"] {
            let tools = editor_tool_schemas(schema_key);
            assert_eq!(tools.len(), 16);
            assert!(tools
                .iter()
                .all(|tool| tool[schema_key]["additionalProperties"] == false));
            assert_eq!(tools[3][schema_key]["properties"]["edits"]["maxItems"], 128);
            assert_eq!(
                tools[6][schema_key]["properties"]["annotations"]["maxItems"],
                MAX_AGENT_ANNOTATIONS_PER_CALL
            );
            assert_eq!(
                tools[7][schema_key]["properties"]["annotation_ids"]["maxItems"],
                MAX_AGENT_ANNOTATIONS_PER_CALL
            );
            assert_eq!(tools[1][schema_key]["required"], json!(["path"]));
            assert_eq!(
                tools[2][schema_key]["required"],
                json!(["path", "start", "end"])
            );
            let diagnostics = tools
                .iter()
                .find(|tool| tool["name"] == "lsp_diagnostics")
                .expect("lsp_diagnostics schema");
            assert_eq!(diagnostics[schema_key]["required"], json!(["scope"]));
            assert_eq!(
                diagnostics[schema_key]["properties"]["offset"]["default"],
                json!(0)
            );
            assert_eq!(
                diagnostics[schema_key]["properties"]["limit"]["default"],
                json!(DEFAULT_LSP_DIAGNOSTIC_LIMIT)
            );
            assert_eq!(
                diagnostics[schema_key]["properties"]["refresh"]["default"],
                json!(false)
            );
            assert_eq!(
                diagnostics[schema_key]["properties"]["wait_ms"]["default"],
                json!(0)
            );
        }
    }

    #[test]
    fn minimal_tool_calls_use_declared_defaults() {
        assert_eq!(
            EditorToolCall::parse("open_file", json!({"path": "main.rs"})).unwrap(),
            EditorToolCall::OpenFile {
                path: "main.rs".to_string(),
                line: 0,
                character: 0,
                target: EditorOpenTarget::Current,
            }
        );
        assert_eq!(
            EditorToolCall::parse(
                "select_text",
                json!({
                    "path": "main.rs",
                    "start": {"line": 1, "character": 0},
                    "end": {"line": 1, "character": 3}
                })
            )
            .unwrap(),
            EditorToolCall::SelectText {
                path: "main.rs".to_string(),
                start: position(1, 0),
                end: position(1, 3),
                kind: EditorSelectionKind::Character,
            }
        );
        assert_eq!(
            EditorToolCall::parse("lsp_diagnostics", json!({"scope": "workspace"})).unwrap(),
            EditorToolCall::LspDiagnostics {
                scope: LspDiagnosticScope::Workspace,
                path: None,
                severity: None,
                source: None,
                code: None,
                range: None,
                offset: 0,
                limit: DEFAULT_LSP_DIAGNOSTIC_LIMIT,
                expected_generation: None,
                refresh: false,
                wait_ms: 0,
            }
        );
    }

    #[test]
    fn tool_parser_rejects_unknown_actions_and_fields() {
        assert_eq!(
            EditorToolCall::parse("create_directory", json!({"path":"go/examples"})).unwrap(),
            EditorToolCall::CreateDirectory {
                path: "go/examples".to_string()
            }
        );
        assert!(
            EditorToolCall::parse("create_directory", json!({"path":"go", "recursive":true}))
                .is_err()
        );
        assert!(EditorToolCall::parse("run_editor_action", json!({"action": "quit"})).is_err());
        assert!(EditorToolCall::parse("get_editor_state", json!({"extra": true})).is_err());
        assert!(
            EditorToolCall::parse("open_file", json!({"path": "main.rs", "tool": "quit"})).is_err()
        );
        assert_eq!(
            EditorToolCall::parse(
                "add_annotations",
                json!({
                    "path": "main.rs",
                    "expected_revision": 3,
                    "annotations": [{"start_line": 1, "message": "Review this."}]
                })
            )
            .unwrap(),
            EditorToolCall::AddAnnotations {
                path: "main.rs".to_string(),
                expected_revision: 3,
                annotations: vec![EditorAnnotationInput {
                    start_line: 1,
                    end_line: None,
                    message: "Review this.".to_string(),
                }],
            }
        );
        assert!(EditorToolCall::parse(
            "dismiss_annotations",
            json!({"annotation_ids": ["id"], "delete_history": true})
        )
        .is_err());
    }

    #[test]
    fn editor_tool_request_round_trips_the_flat_dynamic_tool_shape() {
        let request = EditorToolRequest {
            session_id: SessionId::from_raw("session-1".into()),
            turn: None,
            call: EditorToolCall::GetEditorState {},
        };
        let encoded = serde_json::to_value(&request).unwrap();
        assert_eq!(
            encoded,
            json!({"sessionId": "session-1", "tool": "get_editor_state"})
        );
        assert_eq!(
            serde_json::from_value::<EditorToolRequest>(encoded).unwrap(),
            request
        );
        assert!(serde_json::from_value::<EditorToolRequest>(json!({
            "sessionId": "session-1",
            "tool": "get_editor_state",
            "unexpected": true
        }))
        .is_err());
    }

    #[test]
    fn utf16_edits_replace_unicode_and_preserve_crlf() {
        let contents = "a😀b\r\nsecond\n";
        let edits = [
            EditorTextEdit {
                start: position(0, 1),
                end: position(0, 3),
                new_text: "λ".to_string(),
                old_text: None,
            },
            EditorTextEdit {
                start: position(1, 6),
                end: position(1, 6),
                new_text: "!".to_string(),
                old_text: None,
            },
        ];
        assert_eq!(
            apply_text_edits(contents, &edits).unwrap(),
            "aλb\r\nsecond!\n"
        );
    }

    #[test]
    fn old_text_rejects_a_miscounted_range_and_applies_nothing() {
        let contents = "/// doc\nfn refill() {\n    a;\n    b;\n}\n";
        let edit = |line: usize, old: &str| EditorTextEdit {
            start: position(line, 0),
            end: position(line + 1, 0),
            new_text: "    c;\n".to_string(),
            old_text: Some(old.to_string()),
        };
        // One line too high: the signature, not `a;`.
        let error = apply_text_edits(contents, &[edit(3, "    b;\n"), edit(1, "    a;\n")])
            .unwrap_err()
            .to_string();
        assert!(error.contains("edit 1"), "{error}");
        assert!(error.contains("fn refill() {"), "{error}");
        assert!(error.contains("nothing was applied"), "{error}");
        assert_eq!(
            apply_text_edits(contents, &[edit(2, "    a;\n")]).unwrap(),
            "/// doc\nfn refill() {\n    c;\n    b;\n}\n"
        );
        // An insertion expects an empty range, and CRLF files accept LF old_text.
        let insert = EditorTextEdit {
            start: position(0, 0),
            end: position(1, 0),
            new_text: String::new(),
            old_text: Some("x\n".to_string()),
        };
        assert_eq!(apply_text_edits("x\r\ny", &[insert]).unwrap(), "y");
    }

    #[test]
    fn apply_edits_schema_requires_old_text() {
        let tools = editor_tool_schemas("parameters");
        let apply = tools
            .iter()
            .find(|tool| tool["name"] == "apply_edits")
            .expect("apply_edits schema");
        let item = &apply["parameters"]["properties"]["edits"]["items"];
        assert_eq!(
            item["required"],
            json!(["start", "end", "old_text", "new_text"])
        );
        // Pages can start past line 1, so the first content line is not always 0.
        let description = apply["description"].as_str().unwrap();
        assert!(description.contains("start_line - 1"), "{description}");
    }

    #[test]
    fn invalid_utf16_and_overlapping_edits_fail_closed() {
        assert!(utf16_byte_offset("😀", position(0, 1)).is_err());
        assert!(utf16_byte_offset("abc", position(1, 0)).is_err());
        assert!(utf16_byte_offset("abc", position(0, 4)).is_err());
        let edit = EditorTextEdit {
            start: position(0, 0),
            end: position(0, 2),
            new_text: String::new(),
            old_text: None,
        };
        assert!(apply_text_edits("abc", &[edit.clone(), edit]).is_err());
    }
}
