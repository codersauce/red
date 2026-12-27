//! Detachable terminal protocol shared by the editor, client and session owner.

mod endpoint;
pub use endpoint::*;

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncWrite};

/// Current wire version of Red's detachable-core IPC protocol.
pub const IPC_PROTOCOL_VERSION: u32 = 5;

pub(crate) const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;
/// Maximum aggregate size accepted for a chunked paste operation.
///
/// The owner rejects the paste once accumulated UTF-8 bytes exceed this
/// boundary and clears the pending paste state.
pub const MAX_PENDING_PASTE_BYTES: usize = 16 * 1024 * 1024;
#[cfg(any(unix, test))]
pub(crate) const CLIENT_HEARTBEAT_LEASE: Duration = Duration::from_secs(15);
pub(crate) const CLIENT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const CLIENT_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const CLIENT_RESPONSE_TIMEOUT: Duration = Duration::from_secs(15);
pub(crate) const MAX_TERMINAL_COLUMNS: u16 = 4096;
pub(crate) const MAX_TERMINAL_ROWS: u16 = 4096;
pub(crate) const MAX_TERMINAL_CELLS: usize = 12 * 1024;

/// Terminal-independent input sent by an attached client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InputEvent {
    /// Appearance reported by the terminal attached to this connection.
    TerminalAppearance {
        appearance: crossterm::event::TerminalAppearance,
    },
    /// A normalized keyboard event.
    Key {
        /// Key identity independent of the terminal backend.
        code: KeyCode,
        /// Active modifiers; order has no semantic meaning.
        modifiers: Vec<KeyModifier>,
        /// Press or repeat; omitted by older clients, which sent presses only.
        #[serde(default, skip_serializing_if = "KeyKind::is_press")]
        key_kind: KeyKind,
    },
    /// A complete paste payload.
    Paste {
        /// UTF-8 text to insert.
        text: String,
    },
    /// One frame of a paste split across protocol messages.
    PasteChunk {
        /// UTF-8 fragment to append to the pending paste.
        text: String,
        /// Whether this fragment completes and applies the paste.
        final_chunk: bool,
    },
    /// A terminal mouse event represented by Crossterm's portable DTO.
    Mouse {
        /// Mouse kind, location, and modifiers.
        event: crossterm::event::MouseEvent,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
/// Terminal-independent key identity used by [`InputEvent::Key`].
pub enum KeyCode {
    /// Unicode character input.
    Character(char),
    /// Enter or Return.
    Enter,
    /// Delete the preceding character.
    Backspace,
    /// Escape.
    Escape,
    /// Forward tab.
    Tab,
    /// Reverse tab.
    BackTab,
    /// Numbered function key.
    Function(u8),
    /// Delete the character at the cursor.
    Delete,
    /// Move left.
    Left,
    /// Move right.
    Right,
    /// Move up.
    Up,
    /// Move down.
    Down,
    /// Move to the beginning of a line or region.
    Home,
    /// Move to the end of a line or region.
    End,
    /// Move one viewport page upward.
    PageUp,
    /// Move one viewport page downward.
    PageDown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
/// Keyboard modifier transmitted with a normalized key event.
pub enum KeyModifier {
    /// Control modifier.
    Control,
    /// Alt or Option modifier.
    Alt,
    /// Shift modifier.
    Shift,
}

/// Key lifecycle preserved across attachment IPC so repeats cannot resend prompts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyKind {
    #[default]
    Press,
    Repeat,
}

impl KeyKind {
    fn is_press(&self) -> bool {
        *self == Self::Press
    }
}

/// Client-to-owner protocol messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// Authenticate and attach a rendering client.
    Connect {
        /// Protocol version understood by the client.
        protocol_version: u32,
        /// Secret read from the owner-created token file.
        #[serde(default)]
        reconnect_token: String,
        /// Last rendered owner revision, used to avoid redundant line patches.
        last_revision: Option<u64>,
        /// Client viewport width.
        #[serde(default = "default_columns")]
        columns: u16,
        /// Client viewport height.
        #[serde(default = "default_rows")]
        rows: u16,
        /// Whether this client currently owns interactive focus.
        #[serde(default = "default_focused")]
        focused: bool,
    },
    /// Authenticate a control-only request to stop the owner process.
    StopControl {
        /// Protocol version understood by the controller.
        protocol_version: u32,
        /// Secret read from the owner-created token file.
        reconnect_token: String,
    },
    /// Apply one ordered input event.
    Input {
        /// Client sequence used to correlate the returned render.
        sequence: u64,
        /// Normalized input payload.
        event: InputEvent,
        /// Older clients omit this field and receive legacy system clipboard effects.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        clipboard: Option<crate::clipboard::ClipboardCapabilities>,
    },
    /// Result of an input-scoped clipboard request. Successful writes return no text.
    ClipboardReadResult {
        result: Result<Option<String>, String>,
    },
    /// Delivery feedback from this terminal; clipboard contents are never part of the message.
    ClipboardResult { message: String },
    /// Update the client's viewport dimensions.
    Resize {
        /// Viewport width.
        columns: u16,
        /// Viewport height.
        rows: u16,
    },
    /// Update whether this attachment owns interactive focus.
    Focus {
        /// New focus state.
        focused: bool,
    },
    /// Renew the client's owner lease without changing editor state.
    Heartbeat,
    /// Close this attachment while leaving the owner alive.
    Detach,
    /// Stop the owner after authenticating through an attached connection.
    Stop,
}

const fn default_columns() -> u16 {
    80
}

const fn default_rows() -> u16 {
    24
}

const fn default_focused() -> bool {
    true
}

/// A complete logical line replacement in the next client frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinePatch {
    /// Zero-based screen row replaced by this patch.
    pub row: usize,
    /// Plain-text fallback for clients that do not consume styled spans.
    pub text: String,
    /// Run-length encoded cells. `text` remains as a plain fallback for older clients.
    #[serde(default)]
    pub spans: Vec<StyledSpan>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StyledSpan {
    /// Text cells sharing the accompanying style.
    pub text: String,
    /// Resolved display style for this run.
    pub style: crate::theme::Style,
}

/// Minimal render delta returned by the headless owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderDelta {
    /// Monotonic owner render revision represented by this frame.
    pub revision: u64,
    /// Complete replacements for changed logical screen rows.
    pub lines: Vec<LinePatch>,
    /// Cursor as `(character column, zero-based row)`.
    pub cursor: (usize, usize),
    /// Native cursor visibility and appearance; absent on older owners.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_state: Option<crate::terminal_output::CursorState>,
}

/// Owner-to-client protocol messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    /// Successful handshake and initial render state.
    Connected {
        /// Protocol version spoken by the owner.
        protocol_version: u32,
        /// Initial full or revision-aware render.
        render: RenderDelta,
        /// Owner's clipboard policy, interpreted using the current attachment's environment.
        clipboard: crate::config::ClipboardConfig,
    },
    /// Read only in response to an explicit paste action; no polling or reconnect reads.
    ClipboardRead,
    /// These requests are sent only during an input that advertised a primary selection.
    PrimaryRead,
    /// Base64 keeps even 1 MiB of control characters within the bounded JSON frame.
    RegisterWrite {
        target: crate::clipboard::ClipboardTarget,
        base64: String,
    },
    /// Transient input effect, sent before its Render response and never included in snapshots.
    ClipboardWrite { text: String, final_chunk: bool },
    /// Render response correlated with an input sequence.
    Render {
        /// Sequence from the triggering [`ClientMessage::Input`].
        sequence: u64,
        /// Resulting render state.
        delta: RenderDelta,
        /// The owner is shutting down after this frame.
        #[serde(default)]
        stopped: bool,
    },
    /// Confirmation that the connection detached cleanly.
    Detached,
    /// Confirmation that the owner accepted a stop request.
    Stopped,
    /// Protocol or editor error safe to report to the client.
    Error {
        /// Human-readable failure detail.
        message: String,
    },
}

pub(crate) async fn read_frame<R, T>(reader: &mut R) -> anyhow::Result<Option<T>>
where
    R: AsyncBufRead + Unpin,
    T: DeserializeOwned,
{
    use crate::framing::{read_line, LineEnd};
    let mut bytes = Vec::new();
    match read_line(reader, &mut bytes, MAX_FRAME_BYTES).await? {
        LineEnd::Eof if bytes.is_empty() => Ok(None),
        LineEnd::Eof => anyhow::bail!("detach IPC frame ended before newline"),
        LineEnd::Limit => anyhow::bail!("detach IPC frame is too large"),
        LineEnd::Newline => Ok(Some(serde_json::from_slice(&bytes)?)),
    }
}

pub(crate) async fn read_frame_with_timeout<R, T>(
    reader: &mut R,
    duration: Duration,
    message: &'static str,
) -> anyhow::Result<Option<T>>
where
    R: AsyncBufRead + Unpin,
    T: DeserializeOwned,
{
    tokio::time::timeout(duration, read_frame(reader))
        .await
        .map_err(|_| anyhow::anyhow!(message))?
}

pub(crate) fn validate_terminal_size(columns: u16, rows: u16) -> anyhow::Result<()> {
    anyhow::ensure!(
        columns > 0 && rows > 0,
        "detach terminal size must be non-zero"
    );
    anyhow::ensure!(
        columns <= MAX_TERMINAL_COLUMNS
            && rows <= MAX_TERMINAL_ROWS
            && usize::from(columns) * usize::from(rows) <= MAX_TERMINAL_CELLS,
        "detach terminal size is too large"
    );
    Ok(())
}

pub(crate) async fn write_frame<W, T>(writer: &mut W, value: &T) -> anyhow::Result<()>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let bytes = crate::framing::json_line(value)?;
    anyhow::ensure!(
        bytes.len() <= MAX_FRAME_BYTES,
        "detach IPC frame is too large"
    );
    tokio::time::timeout(
        CLIENT_WRITE_TIMEOUT,
        crate::framing::write_frame(writer, &bytes),
    )
    .await
    .map_err(|_| anyhow::anyhow!("detach IPC client write timed out"))??;
    Ok(())
}
