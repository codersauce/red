//! Versioned local IPC for detachable editor sessions.

use std::sync::Arc;
#[cfg(any(unix, test))]
use std::time::Duration;

#[cfg(unix)]
use std::{cell::Cell, path::Path, rc::Rc};

pub use crate::session_ipc::*;
use tokio::{
    io::{AsyncRead, AsyncWrite, BufReader, ReadHalf, WriteHalf},
    sync::Mutex,
};

#[cfg(unix)]
use tokio::{io::AsyncBufRead, net::UnixStream};

/// Small persistent owner used to validate detach mechanics.
#[derive(Debug, Clone)]
pub struct HeadlessOwner {
    lines: Vec<String>,
    cursor: (usize, usize),
    revision: u64,
    pending_paste: String,
}

impl HeadlessOwner {
    /// Creates a minimal owner initialized with `text` and a cursor at origin.
    #[must_use]
    pub fn new(text: &str) -> Self {
        let mut lines = text.split('\n').map(str::to_string).collect::<Vec<_>>();
        if lines.is_empty() {
            lines.push(String::new());
        }
        Self {
            lines,
            cursor: (0, 0),
            revision: 0,
            pending_paste: String::new(),
        }
    }

    #[must_use]
    /// Returns the current render revision.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn snapshot(&self, last_revision: Option<u64>) -> RenderDelta {
        let lines = if last_revision == Some(self.revision) {
            Vec::new()
        } else {
            self.lines
                .iter()
                .enumerate()
                .map(|(row, text)| LinePatch {
                    row,
                    text: text.clone(),
                    spans: vec![StyledSpan {
                        text: text.clone(),
                        style: crate::theme::Style::default(),
                    }],
                })
                .collect()
        };
        RenderDelta {
            revision: self.revision,
            lines,
            cursor: self.cursor,
            cursor_state: None,
        }
    }

    fn apply(&mut self, event: InputEvent) -> anyhow::Result<RenderDelta> {
        let intermediate_paste = matches!(
            &event,
            InputEvent::PasteChunk {
                final_chunk: false,
                ..
            }
        );
        let changed_row = match event {
            InputEvent::TerminalAppearance { .. } => Vec::new(),
            InputEvent::Key {
                code, modifiers, ..
            } => {
                self.pending_paste.clear();
                anyhow::ensure!(
                    modifiers.is_empty(),
                    "detach spike only accepts unmodified editing keys"
                );
                self.apply_key(code)?
            }
            InputEvent::Paste { text } => {
                self.pending_paste.clear();
                self.apply_paste(&text)
            }
            InputEvent::PasteChunk { text, final_chunk } => {
                let next_size = self.pending_paste.len().saturating_add(text.len());
                if next_size > MAX_PENDING_PASTE_BYTES {
                    self.pending_paste.clear();
                    anyhow::bail!(
                        "detach paste exceeds {MAX_PENDING_PASTE_BYTES} bytes before completion"
                    );
                }
                self.pending_paste.push_str(&text);
                if final_chunk {
                    let text = std::mem::take(&mut self.pending_paste);
                    self.apply_paste(&text)
                } else {
                    Vec::new()
                }
            }
            InputEvent::Mouse { event } => {
                self.pending_paste.clear();
                let row = usize::from(event.row).min(self.lines.len().saturating_sub(1));
                let column = usize::from(event.column).min(self.lines[row].chars().count());
                self.cursor = (column, row);
                Vec::new()
            }
        };
        if !intermediate_paste {
            self.revision = self.revision.saturating_add(1);
        }
        Ok(RenderDelta {
            revision: self.revision,
            lines: changed_row
                .into_iter()
                .map(|row| LinePatch {
                    row,
                    text: self.lines[row].clone(),
                    spans: vec![StyledSpan {
                        text: self.lines[row].clone(),
                        style: crate::theme::Style::default(),
                    }],
                })
                .collect(),
            cursor: self.cursor,
            cursor_state: None,
        })
    }

    fn apply_key(&mut self, code: KeyCode) -> anyhow::Result<Vec<usize>> {
        match code {
            KeyCode::Character(character) => {
                let (column, row) = self.cursor;
                let byte = char_to_byte(&self.lines[row], column);
                self.lines[row].insert(byte, character);
                self.cursor.0 += 1;
                Ok(vec![row])
            }
            KeyCode::Enter => {
                let (column, row) = self.cursor;
                let byte = char_to_byte(&self.lines[row], column);
                let suffix = self.lines[row].split_off(byte);
                self.lines.insert(row + 1, suffix);
                self.cursor = (0, row + 1);
                Ok(vec![row, row + 1])
            }
            KeyCode::Backspace => {
                let (column, row) = self.cursor;
                anyhow::ensure!(column > 0, "backspace at line start is outside spike scope");
                let start = char_to_byte(&self.lines[row], column - 1);
                let end = char_to_byte(&self.lines[row], column);
                self.lines[row].replace_range(start..end, "");
                self.cursor.0 -= 1;
                Ok(vec![row])
            }
            KeyCode::Tab => self.apply_key(KeyCode::Character('\t')),
            KeyCode::Delete => {
                let (column, row) = self.cursor;
                let line_len = self.lines[row].chars().count();
                if column >= line_len {
                    return Ok(Vec::new());
                }
                let start = char_to_byte(&self.lines[row], column);
                let end = char_to_byte(&self.lines[row], column + 1);
                self.lines[row].replace_range(start..end, "");
                Ok(vec![row])
            }
            KeyCode::Left => {
                self.cursor.0 = self.cursor.0.saturating_sub(1);
                Ok(Vec::new())
            }
            KeyCode::Right => {
                self.cursor.0 = (self.cursor.0 + 1).min(self.lines[self.cursor.1].chars().count());
                Ok(Vec::new())
            }
            KeyCode::Up => {
                self.cursor.1 = self.cursor.1.saturating_sub(1);
                self.cursor.0 = self.cursor.0.min(self.lines[self.cursor.1].chars().count());
                Ok(Vec::new())
            }
            KeyCode::Down => {
                self.cursor.1 = (self.cursor.1 + 1).min(self.lines.len().saturating_sub(1));
                self.cursor.0 = self.cursor.0.min(self.lines[self.cursor.1].chars().count());
                Ok(Vec::new())
            }
            KeyCode::Home => {
                self.cursor.0 = 0;
                Ok(Vec::new())
            }
            KeyCode::End => {
                self.cursor.0 = self.lines[self.cursor.1].chars().count();
                Ok(Vec::new())
            }
            KeyCode::Escape
            | KeyCode::BackTab
            | KeyCode::Function(_)
            | KeyCode::PageUp
            | KeyCode::PageDown => Ok(Vec::new()),
        }
    }

    fn apply_paste(&mut self, text: &str) -> Vec<usize> {
        let (column, row) = self.cursor;
        let byte = char_to_byte(&self.lines[row], column);
        self.lines[row].insert_str(byte, text);
        self.cursor.0 += text.chars().count();
        vec![row]
    }
}

fn char_to_byte(text: &str, character_index: usize) -> usize {
    text.char_indices()
        .nth(character_index)
        .map_or(text.len(), |(byte, _)| byte)
}

#[cfg(unix)]
/// Runs the detachable editor owner until an authenticated client stops it.
///
/// Only one interactive client may be attached at a time. Background editor
/// work continues while detached, and pending paste state is cleared whenever
/// an attachment ends.
pub async fn serve_editor_session(
    session: &BoundSession,
    core: crate::editor::DetachedEditorCore,
) -> anyhow::Result<()> {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async move {
            let _perf_session = crate::perf::PerfSession::start();
            let core = Rc::new(tokio::sync::Mutex::new(core));
            let attached = Rc::new(Cell::new(false));
            let (stop_sender, mut stop_receiver) = tokio::sync::mpsc::unbounded_channel();
            let mut background_interval = tokio::time::interval(Duration::from_millis(10));
            background_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    biased;
                    Some(()) = stop_receiver.recv() => {
                        core.lock().await.shutdown().await;
                        return Ok(());
                    }
                    accepted = session.listener.accept() => {
                        let (stream, _) = accepted?;
                        if attached.get() {
                            tokio::task::spawn_local(reject_busy_connection(
                                stream,
                                session.token().to_string(),
                                stop_sender.clone(),
                            ));
                            continue;
                        }
                        attached.set(true);
                        let core = Rc::clone(&core);
                        let attached = Rc::clone(&attached);
                        let token = session.token().to_string();
                        let stop_sender = stop_sender.clone();
                        tokio::task::spawn_local(async move {
                            let stop = serve_editor_connection(stream, &token, Rc::clone(&core))
                                .await
                                .unwrap_or(false);
                            let mut core = core.lock().await;
                            core.clear_pending_paste();
                            core.client_disconnected();
                            attached.set(false);
                            if stop {
                                _ = stop_sender.send(());
                            }
                        });
                    }
                    _ = background_interval.tick() => {
                        let mut core = core.lock().await;
                        core.tick().await?;
                        if core.stopped() {
                            core.shutdown().await;
                            return Ok(());
                        }
                    }
                }
            }
        })
        .await
}

#[cfg(unix)]
async fn serve_editor_connection(
    stream: UnixStream,
    expected_token: &str,
    core: Rc<tokio::sync::Mutex<crate::editor::DetachedEditorCore>>,
) -> anyhow::Result<bool> {
    let (reader, mut writer) = tokio::io::split(stream);
    let mut reader = BufReader::new(reader);
    let handshake = tokio::time::timeout(
        CLIENT_HANDSHAKE_TIMEOUT,
        read_frame::<_, ClientMessage>(&mut reader),
    )
    .await
    .map_err(|_| anyhow::anyhow!("detach IPC connect handshake timed out"))??;
    if let Some(ClientMessage::StopControl {
        protocol_version,
        reconnect_token,
    }) = &handshake
    {
        if *protocol_version == IPC_PROTOCOL_VERSION && reconnect_token == expected_token {
            write_frame(&mut writer, &ServerMessage::Stopped).await?;
            return Ok(true);
        }
        write_frame(
            &mut writer,
            &ServerMessage::Error {
                message: "detach protocol version or reconnect token mismatch".to_string(),
            },
        )
        .await?;
        return Ok(false);
    }
    let Some(ClientMessage::Connect {
        protocol_version,
        reconnect_token,
        last_revision,
        columns,
        rows,
        focused,
    }) = handshake
    else {
        write_frame(
            &mut writer,
            &ServerMessage::Error {
                message: "first detach message must be a connect handshake".to_string(),
            },
        )
        .await?;
        return Ok(false);
    };
    if protocol_version != IPC_PROTOCOL_VERSION || reconnect_token != expected_token {
        write_frame(
            &mut writer,
            &ServerMessage::Error {
                message: "detach protocol version or reconnect token mismatch".to_string(),
            },
        )
        .await?;
        return Ok(false);
    }
    validate_terminal_size(columns, rows)?;
    let displayed_whats_new = {
        let mut core = core.lock().await;
        core.clear_pending_paste();
        core.resize(columns, rows).await?;
        core.focus(focused).await?;
        core.prepare_startup_welcome()?;
        core.prepare_startup_whats_new()?
    };
    let render = core.lock().await.snapshot(last_revision);
    let clipboard = core.lock().await.clipboard_config();
    let mut client_revision = render.revision;
    write_frame(
        &mut writer,
        &ServerMessage::Connected {
            protocol_version: IPC_PROTOCOL_VERSION,
            render,
            clipboard,
        },
    )
    .await?;
    if displayed_whats_new {
        core.lock().await.mark_whats_new_presented();
    }
    core.lock().await.mark_frame_presented(client_revision);

    loop {
        let message = tokio::time::timeout(CLIENT_HEARTBEAT_LEASE, read_frame(&mut reader)).await;
        let Ok(message) = message else {
            return Ok(false);
        };
        let Some(message) = message? else {
            return Ok(false);
        };
        match message {
            ClientMessage::Input { sequence, event } => {
                let mut core = core.lock().await;
                let delta =
                    input_with_client_clipboard(&mut core, event, &mut reader, &mut writer).await?;
                let clipboard_write = core.take_clipboard_write();
                client_revision = delta.revision;
                let stopped = core.stopped();
                drop(core);
                if let Some(text) = clipboard_write {
                    write_clipboard_effect(&mut writer, &text).await?;
                }
                write_frame(&mut writer, &ServerMessage::Render { sequence, delta }).await?;
                if stopped {
                    return Ok(true);
                }
            }
            ClientMessage::Resize { columns, rows } => {
                validate_terminal_size(columns, rows)?;
                let delta = core.lock().await.resize(columns, rows).await?;
                client_revision = delta.revision;
                write_frame(
                    &mut writer,
                    &ServerMessage::Render {
                        sequence: /*sequence*/ 0,
                        delta,
                    },
                )
                .await?;
            }
            ClientMessage::ClipboardResult { message } => {
                anyhow::ensure!(message.len() <= 4096, "clipboard result message too large");
                let delta = core.lock().await.clipboard_result(message)?;
                client_revision = delta.revision;
                write_frame(&mut writer, &ServerMessage::Render { sequence: 0, delta }).await?;
            }
            ClientMessage::Focus { focused } => {
                let delta = core.lock().await.focus(focused).await?;
                client_revision = delta.revision;
                write_frame(
                    &mut writer,
                    &ServerMessage::Render {
                        sequence: /*sequence*/ 0,
                        delta,
                    },
                )
                .await?;
            }
            ClientMessage::Heartbeat => {
                let mut core = core.lock().await;
                let delta = core.snapshot(Some(client_revision));
                let copy = core.take_clipboard_write();
                drop(core);
                if let Some(text) = copy {
                    write_clipboard_effect(&mut writer, &text).await?;
                }
                client_revision = delta.revision;
                write_frame(
                    &mut writer,
                    &ServerMessage::Render {
                        sequence: /*sequence*/ 0,
                        delta,
                    },
                )
                .await?;
            }
            ClientMessage::Detach => {
                write_frame(&mut writer, &ServerMessage::Detached).await?;
                return Ok(false);
            }
            ClientMessage::Stop => {
                write_frame(&mut writer, &ServerMessage::Stopped).await?;
                return Ok(true);
            }
            ClientMessage::Connect { .. } | ClientMessage::ClipboardReadResult { .. } => {
                write_frame(
                    &mut writer,
                    &ServerMessage::Error {
                        message: "connection is already initialized".to_string(),
                    },
                )
                .await?;
            }
            ClientMessage::StopControl { .. } => {
                write_frame(
                    &mut writer,
                    &ServerMessage::Error {
                        message: "connection is already initialized".to_string(),
                    },
                )
                .await?;
            }
        }
        core.lock().await.mark_frame_presented(client_revision);
    }
}

#[cfg(unix)]
async fn reject_busy_connection(
    stream: UnixStream,
    expected_token: String,
    stop_sender: tokio::sync::mpsc::UnboundedSender<()>,
) {
    let (reader, mut writer) = tokio::io::split(stream);
    let mut reader = BufReader::new(reader);
    let message = tokio::time::timeout(
        Duration::from_secs(1),
        read_frame::<_, ClientMessage>(&mut reader),
    )
    .await;
    if let Ok(Ok(Some(ClientMessage::StopControl {
        protocol_version,
        reconnect_token,
    }))) = message
    {
        if protocol_version == IPC_PROTOCOL_VERSION && reconnect_token == expected_token {
            _ = write_frame(&mut writer, &ServerMessage::Stopped).await;
            _ = stop_sender.send(());
            return;
        }
    }
    _ = write_frame(
        &mut writer,
        &ServerMessage::Error {
            message: "detach session already has an attached client".to_string(),
        },
    )
    .await;
}

#[cfg(unix)]
/// Connects an interactive client to a named detachable session.
///
/// The reconnect token is read from the private rendezvous file and presented
/// during the protocol handshake.
pub async fn connect_session(
    directory: &Path,
    name: &str,
    last_revision: Option<u64>,
    size: (u16, u16),
) -> anyhow::Result<HeadlessClient<UnixStream>> {
    let paths = SessionPaths::new(directory, name)?;
    let token = std::fs::read_to_string(&paths.token)?;
    let stream = UnixStream::connect(&paths.socket).await?;
    HeadlessClient::connect_session(stream, token.trim(), last_revision, size, true).await
}

#[cfg(unix)]
/// Authenticates a control connection and asks a named owner to shut down.
pub async fn stop_session(directory: &Path, name: &str) -> anyhow::Result<()> {
    let paths = SessionPaths::new(directory, name)?;
    let token = std::fs::read_to_string(&paths.token)?;
    let stream = UnixStream::connect(&paths.socket).await?;
    let (reader, mut writer) = tokio::io::split(stream);
    write_frame(
        &mut writer,
        &ClientMessage::StopControl {
            protocol_version: IPC_PROTOCOL_VERSION,
            reconnect_token: token.trim().to_string(),
        },
    )
    .await?;
    let mut reader = BufReader::new(reader);
    match read_frame_with_timeout(
        &mut reader,
        CLIENT_HANDSHAKE_TIMEOUT,
        "detach IPC stop response timed out",
    )
    .await?
    {
        Some(ServerMessage::Stopped) => Ok(()),
        Some(ServerMessage::Error { message }) => anyhow::bail!(message),
        other => anyhow::bail!("unexpected stop response: {other:?}"),
    }
}

#[cfg(unix)]
async fn input_with_client_clipboard(
    core: &mut crate::editor::DetachedEditorCore,
    event: InputEvent,
    reader: &mut (impl AsyncBufRead + Unpin),
    writer: &mut (impl AsyncWrite + Unpin),
) -> anyhow::Result<RenderDelta> {
    let (requests, mut reads) = tokio::sync::mpsc::unbounded_channel();
    let input = core.input_with_clipboard_reader(event, requests);
    tokio::pin!(input);
    loop {
        tokio::select! {
            result = &mut input => return result,
            Some(reply) = reads.recv() => {
                write_frame(writer, &ServerMessage::ClipboardRead).await?;
                let response = read_frame_with_timeout(reader, Duration::from_secs(3), "clipboard client read timed out").await?;
                let Some(ClientMessage::ClipboardReadResult { result }) = response else { anyhow::bail!("expected clipboard read response"); };
                match &result {
                    Ok(Some(text)) => anyhow::ensure!(text.len() <= crate::clipboard::MAX_CLIPBOARD_BYTES, "clipboard read exceeds 1 MiB"),
                    Err(message) => anyhow::ensure!(message.len() <= 4096, "clipboard read error too large"),
                    _ => {}
                }
                let _ = reply.send(result);
            }
        }
    }
}

/// Send one complete copy in bounded IPC frames. The client reassembles it before delivery.
#[cfg(any(unix, test))]
async fn write_clipboard_effect(
    writer: &mut (impl AsyncWrite + Unpin),
    text: &str,
) -> anyhow::Result<()> {
    let mut remaining = text;
    loop {
        let mut end = remaining.len().min(128 * 1024);
        while !remaining.is_char_boundary(end) {
            end -= 1;
        }
        let final_chunk = end == remaining.len();
        write_frame(
            writer,
            &ServerMessage::ClipboardWrite {
                text: remaining[..end].to_owned(),
                final_chunk,
            },
        )
        .await?;
        if final_chunk {
            return Ok(());
        }
        remaining = &remaining[end..];
    }
}

/// Serve one attached client over any ordered local byte stream.
///
/// # Errors
///
/// Returns an error for invalid framing, version mismatch, disconnect, or invalid input.
pub async fn serve_connection<S>(stream: S, owner: Arc<Mutex<HeadlessOwner>>) -> anyhow::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (reader, mut writer) = tokio::io::split(stream);
    let mut reader = BufReader::new(reader);
    let Some(ClientMessage::Connect {
        protocol_version,
        last_revision,
        columns,
        rows,
        ..
    }) = read_frame_with_timeout(
        &mut reader,
        CLIENT_HANDSHAKE_TIMEOUT,
        "detach IPC connect handshake timed out",
    )
    .await?
    else {
        anyhow::bail!("first detach message must be a connect handshake");
    };
    anyhow::ensure!(
        protocol_version == IPC_PROTOCOL_VERSION,
        "unsupported detach protocol version {protocol_version}"
    );
    validate_terminal_size(columns, rows)?;
    let render = owner.lock().await.snapshot(last_revision);
    let mut client_revision = render.revision;
    write_frame(
        &mut writer,
        &ServerMessage::Connected {
            protocol_version: IPC_PROTOCOL_VERSION,
            render,
            clipboard: crate::config::ClipboardConfig::default(),
        },
    )
    .await?;

    while let Some(message) = read_frame_with_timeout(
        &mut reader,
        CLIENT_HEARTBEAT_LEASE,
        "detach IPC client heartbeat timed out",
    )
    .await?
    {
        match message {
            ClientMessage::Input {
                sequence, event, ..
            } => {
                let delta = owner.lock().await.apply(event)?;
                client_revision = delta.revision;
                write_frame(&mut writer, &ServerMessage::Render { sequence, delta }).await?;
            }
            ClientMessage::Connect { .. } | ClientMessage::ClipboardReadResult { .. } => {
                write_frame(
                    &mut writer,
                    &ServerMessage::Error {
                        message: "connection is already initialized".to_string(),
                    },
                )
                .await?;
            }
            ClientMessage::StopControl { .. } => {
                write_frame(
                    &mut writer,
                    &ServerMessage::Error {
                        message: "control messages are not supported by this owner".to_string(),
                    },
                )
                .await?;
            }
            ClientMessage::Resize { columns, rows } => {
                validate_terminal_size(columns, rows)?;
                let delta = owner.lock().await.snapshot(/*last_revision*/ None);
                client_revision = delta.revision;
                write_frame(
                    &mut writer,
                    &ServerMessage::Render {
                        sequence: /*sequence*/ 0,
                        delta,
                    },
                )
                .await?;
            }
            ClientMessage::Focus { .. } => {
                let delta = owner.lock().await.snapshot(/*last_revision*/ None);
                client_revision = delta.revision;
                write_frame(
                    &mut writer,
                    &ServerMessage::Render {
                        sequence: /*sequence*/ 0,
                        delta,
                    },
                )
                .await?;
            }
            ClientMessage::Heartbeat | ClientMessage::ClipboardResult { .. } => {
                let delta = owner.lock().await.snapshot(Some(client_revision));
                client_revision = delta.revision;
                write_frame(
                    &mut writer,
                    &ServerMessage::Render {
                        sequence: /*sequence*/ 0,
                        delta,
                    },
                )
                .await?;
            }
            ClientMessage::Detach => {
                write_frame(&mut writer, &ServerMessage::Detached).await?;
                return Ok(());
            }
            ClientMessage::Stop => {
                write_frame(&mut writer, &ServerMessage::Stopped).await?;
                return Ok(());
            }
        }
    }
    Ok(())
}

/// Request/response client for a single attached terminal.
pub struct HeadlessClient<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    reader: BufReader<ReadHalf<S>>,
    writer: WriteHalf<S>,
    next_sequence: u64,
    /// Render returned by the successful connection handshake.
    pub initial_render: RenderDelta,
    pub clipboard_config: crate::config::ClipboardConfig,
    clipboard_write: Option<String>,
}

impl<S> HeadlessClient<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    /// Connect and negotiate the exact IPC protocol version.
    ///
    /// # Errors
    ///
    /// Returns an error for transport failure, protocol mismatch, or an invalid reply.
    pub async fn connect(stream: S, last_revision: Option<u64>) -> anyhow::Result<Self> {
        Self::connect_session(stream, "", last_revision, (80, 24), true).await
    }

    /// Connects with explicit authentication, viewport, and focus state.
    ///
    /// `last_revision` lets a reconnecting client request an empty initial
    /// line set when it already holds the owner's current render.
    pub async fn connect_session(
        stream: S,
        reconnect_token: &str,
        last_revision: Option<u64>,
        size: (u16, u16),
        focused: bool,
    ) -> anyhow::Result<Self> {
        validate_terminal_size(size.0, size.1)?;
        let (reader, mut writer) = tokio::io::split(stream);
        write_frame(
            &mut writer,
            &ClientMessage::Connect {
                protocol_version: IPC_PROTOCOL_VERSION,
                reconnect_token: reconnect_token.to_string(),
                last_revision,
                columns: size.0,
                rows: size.1,
                focused,
            },
        )
        .await?;
        let mut reader = BufReader::new(reader);
        let (protocol_version, render, clipboard_config) = match read_frame_with_timeout(
            &mut reader,
            CLIENT_HANDSHAKE_TIMEOUT,
            "detach IPC connect response timed out",
        )
        .await?
        {
            Some(ServerMessage::Connected {
                protocol_version,
                render,
                clipboard,
            }) => (protocol_version, render, clipboard),
            Some(ServerMessage::Error { message }) => anyhow::bail!(message),
            _ => anyhow::bail!("detach owner did not return a connect response"),
        };
        anyhow::ensure!(
            protocol_version == IPC_PROTOCOL_VERSION,
            "detach owner selected unsupported protocol version {protocol_version}"
        );
        Ok(Self {
            reader,
            writer,
            next_sequence: 1,
            initial_render: render,
            clipboard_config,
            clipboard_write: None,
        })
    }

    /// Submit one normalized event and wait for its correlated render delta.
    ///
    /// # Errors
    ///
    /// Returns an error for transport failure or an invalid/out-of-order reply.
    pub async fn input(&mut self, event: InputEvent) -> anyhow::Result<RenderDelta> {
        self.input_with_clipboard(event, None).await
    }

    /// Consumes the latest copy, retained across responses such as paste chunks.
    pub fn take_clipboard_write(&mut self) -> Option<String> {
        self.clipboard_write.take()
    }

    pub async fn clipboard_result(&mut self, message: String) -> anyhow::Result<RenderDelta> {
        write_frame(
            &mut self.writer,
            &ClientMessage::ClipboardResult { message },
        )
        .await?;
        self.expect_control_render().await
    }

    pub async fn input_with_clipboard(
        &mut self,
        event: InputEvent,
        clipboard: Option<String>,
    ) -> anyhow::Result<RenderDelta> {
        let mut provider = crate::clipboard::MemoryClipboardProvider::from(Arc::new(
            std::sync::Mutex::new(clipboard),
        ));
        self.input_with_provider(event, &mut provider).await
    }

    /// Service clipboard requests only while the owner is executing this input.
    pub async fn input_with_provider(
        &mut self,
        event: InputEvent,
        clipboard: &mut dyn crate::clipboard::ClipboardProvider,
    ) -> anyhow::Result<RenderDelta> {
        let sequence = self.next_sequence;
        self.next_sequence = self.next_sequence.saturating_add(1);
        write_frame(&mut self.writer, &ClientMessage::Input { sequence, event }).await?;
        self.expect_render(sequence, clipboard).await
    }

    async fn expect_render(
        &mut self,
        sequence: u64,
        clipboard: &mut dyn crate::clipboard::ClipboardProvider,
    ) -> anyhow::Result<RenderDelta> {
        let mut pending_copy = String::new();
        let mut copy_in_progress = false;
        let mut copy_complete = false;
        loop {
            match read_frame_with_timeout(
                &mut self.reader,
                CLIENT_RESPONSE_TIMEOUT,
                "detach IPC input response timed out",
            )
            .await?
            {
                Some(ServerMessage::ClipboardRead) => {
                    let message = clipboard_read_result(clipboard.read_text().await);
                    write_frame(&mut self.writer, &message).await?;
                }
                Some(ServerMessage::Render {
                    sequence: response_sequence,
                    delta,
                }) if response_sequence == sequence => {
                    anyhow::ensure!(!copy_in_progress, "incomplete clipboard effect");
                    return Ok(delta);
                }
                Some(ServerMessage::ClipboardWrite { text, final_chunk }) => {
                    anyhow::ensure!(
                        !copy_complete,
                        "multiple clipboard effects for one response"
                    );
                    anyhow::ensure!(
                        pending_copy.len().saturating_add(text.len())
                            <= crate::clipboard::MAX_CLIPBOARD_BYTES,
                        "clipboard effect exceeds 1 MiB"
                    );
                    pending_copy.push_str(&text);
                    copy_in_progress = !final_chunk;
                    if final_chunk {
                        copy_complete = true;
                        self.clipboard_write = Some(std::mem::take(&mut pending_copy));
                    }
                }
                Some(ServerMessage::Error { message }) => anyhow::bail!(message),
                _ => anyhow::bail!("unexpected detach input response"),
            }
        }
    }

    /// Updates the remote viewport size and returns the resulting render.
    pub async fn resize(&mut self, columns: u16, rows: u16) -> anyhow::Result<RenderDelta> {
        validate_terminal_size(columns, rows)?;
        write_frame(&mut self.writer, &ClientMessage::Resize { columns, rows }).await?;
        self.expect_control_render().await
    }

    /// Updates interactive focus and returns the resulting render.
    pub async fn focus(&mut self, focused: bool) -> anyhow::Result<RenderDelta> {
        write_frame(&mut self.writer, &ClientMessage::Focus { focused }).await?;
        self.expect_control_render().await
    }

    /// Renews the owner lease and obtains any render newer than the client state.
    pub async fn heartbeat(&mut self) -> anyhow::Result<RenderDelta> {
        write_frame(&mut self.writer, &ClientMessage::Heartbeat).await?;
        self.expect_control_render().await
    }

    /// Closes this attachment while leaving the remote editor owner running.
    pub async fn detach(&mut self) -> anyhow::Result<()> {
        write_frame(&mut self.writer, &ClientMessage::Detach).await?;
        match read_frame_with_timeout(
            &mut self.reader,
            CLIENT_HANDSHAKE_TIMEOUT,
            "detach IPC detach response timed out",
        )
        .await?
        {
            Some(ServerMessage::Detached) => Ok(()),
            other => anyhow::bail!("unexpected detach response: {other:?}"),
        }
    }

    /// Requests shutdown through this authenticated attachment.
    pub async fn stop(&mut self) -> anyhow::Result<()> {
        write_frame(&mut self.writer, &ClientMessage::Stop).await?;
        match read_frame_with_timeout(
            &mut self.reader,
            CLIENT_HANDSHAKE_TIMEOUT,
            "detach IPC stop response timed out",
        )
        .await?
        {
            Some(ServerMessage::Stopped) => Ok(()),
            other => anyhow::bail!("unexpected stop response: {other:?}"),
        }
    }

    async fn expect_control_render(&mut self) -> anyhow::Result<RenderDelta> {
        self.expect_render(0, &mut crate::clipboard::DisabledClipboardProvider)
            .await
    }
}

// Native text can expand sixfold when JSON escapes control characters. Report a
// bounded failure rather than disconnecting and losing the in-flight paste.
fn clipboard_read_result(result: anyhow::Result<Option<String>>) -> ClientMessage {
    let result = result
        .and_then(|text| {
            anyhow::ensure!(
                text.as_ref()
                    .is_none_or(|text| text.len() <= crate::clipboard::MAX_CLIPBOARD_BYTES),
                "clipboard read exceeds 1 MiB"
            );
            Ok(text)
        })
        .map_err(|error| error.to_string().chars().take(1024).collect());
    let message = ClientMessage::ClipboardReadResult { result };
    if serde_json::to_vec(&message).is_ok_and(|bytes| bytes.len() < MAX_FRAME_BYTES) {
        message
    } else {
        ClientMessage::ClipboardReadResult {
            result: Err(
                "clipboard text exceeds the detach frame limit; using Red's register".into(),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_ipc_defaults_older_clients_to_press_and_preserves_repeat() {
        let old = serde_json::json!({"kind":"key", "code":"enter", "modifiers":["alt"]});
        let press: InputEvent = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(
            press,
            InputEvent::Key {
                code: KeyCode::Enter,
                modifiers: vec![KeyModifier::Alt],
                key_kind: KeyKind::Press
            }
        );
        assert_eq!(serde_json::to_value(press).unwrap(), old);
        let repeat = InputEvent::Key {
            code: KeyCode::Enter,
            modifiers: Vec::new(),
            key_kind: KeyKind::Repeat,
        };
        assert_eq!(
            serde_json::from_value::<InputEvent>(serde_json::to_value(&repeat).unwrap()).unwrap(),
            repeat
        );
    }

    #[tokio::test]
    async fn rejects_oversized_frames_before_the_delimiter_arrives() {
        let bytes = vec![b'x'; MAX_FRAME_BYTES + 1];
        let mut reader = BufReader::with_capacity(64, bytes.as_slice());

        let error = read_frame::<_, serde_json::Value>(&mut reader)
            .await
            .unwrap_err()
            .to_string();

        assert!(error.contains("detach IPC frame is too large"));
    }

    #[tokio::test]
    async fn rejects_unterminated_frames() {
        let bytes = br#"{"type":"heartbeat"}"#;
        let mut reader = BufReader::new(bytes.as_slice());

        let error = read_frame::<_, ClientMessage>(&mut reader)
            .await
            .unwrap_err()
            .to_string();

        assert!(error.contains("detach IPC frame ended before newline"));
    }

    #[tokio::test]
    async fn silent_peers_do_not_hold_client_reads_forever() {
        let (_writer, reader) = tokio::io::duplex(64);
        let mut reader = BufReader::new(reader);

        let error = read_frame_with_timeout::<_, ServerMessage>(
            &mut reader,
            Duration::from_millis(20),
            "test response timed out",
        )
        .await
        .unwrap_err()
        .to_string();

        assert!(error.contains("test response timed out"));
    }

    #[test]
    fn validates_terminal_dimensions_and_total_cell_count() {
        assert!(validate_terminal_size(80, 24).is_ok());
        assert!(validate_terminal_size(0, 24).is_err());
        assert!(validate_terminal_size(80, 0).is_err());
        assert!(validate_terminal_size(MAX_TERMINAL_COLUMNS + 1, 1).is_err());
        assert!(validate_terminal_size(2048, 1024).is_err());
    }

    #[test]
    fn maximum_terminal_frame_fits_the_advertised_frame_budget() {
        use crate::{color::Color, theme::Style};

        let style = Style {
            fg: Some(Color::Rgba {
                r: 255,
                g: 255,
                b: 255,
                a: 255,
            }),
            bg: Some(Color::Rgba {
                r: 0,
                g: 0,
                b: 0,
                a: 255,
            }),
            bold: true,
            italic: true,
            underline: true,
        };
        let row_width = usize::from(MAX_TERMINAL_COLUMNS);
        let rows = MAX_TERMINAL_CELLS / row_width;
        let message = ServerMessage::Connected {
            protocol_version: IPC_PROTOCOL_VERSION,
            clipboard: crate::config::ClipboardConfig::default(),
            render: RenderDelta {
                revision: 1,
                lines: (0..rows)
                    .map(|row| LinePatch {
                        row,
                        text: "\u{1}".repeat(row_width),
                        spans: (0..row_width)
                            .map(|column| StyledSpan {
                                text: "\u{1}".to_string(),
                                style: Style {
                                    bold: column % 2 == 0,
                                    ..style.clone()
                                },
                            })
                            .collect(),
                    })
                    .collect(),
                cursor: (0, 0),
                cursor_state: None,
            },
        };

        assert_eq!(row_width * rows, MAX_TERMINAL_CELLS);
        assert!(serde_json::to_vec(&message).unwrap().len() < MAX_FRAME_BYTES);
    }

    #[test]
    fn escaped_clipboard_reads_report_a_bounded_error_without_disconnect() {
        let plain =
            clipboard_read_result(Ok(Some("x".repeat(crate::clipboard::MAX_CLIPBOARD_BYTES))));
        assert!(matches!(
            plain,
            ClientMessage::ClipboardReadResult {
                result: Ok(Some(_))
            }
        ));
        let escaped =
            clipboard_read_result(Ok(Some("\0".repeat(crate::clipboard::MAX_CLIPBOARD_BYTES))));
        assert!(matches!(
            escaped,
            ClientMessage::ClipboardReadResult { result: Err(_) }
        ));
    }

    #[tokio::test]
    async fn clipboard_ipc_chunks_reassemble_unicode_without_repeating_writes() {
        let text = "\0👻\n".repeat(crate::clipboard::MAX_CLIPBOARD_BYTES / 6);
        let (mut writer, reader) = tokio::io::duplex(1024);
        let mut reader = BufReader::new(reader);
        let receive = async {
            let mut assembled = String::new();
            let mut chunks = 0;
            loop {
                let Some(ServerMessage::ClipboardWrite { text, final_chunk }) =
                    read_frame(&mut reader).await.unwrap()
                else {
                    panic!("expected clipboard chunk")
                };
                assert!(text.len() <= 128 * 1024);
                assembled.push_str(&text);
                chunks += 1;
                if final_chunk {
                    break;
                }
            }
            assert_eq!(assembled, text);
            assert!(chunks > 1);
        };
        let (sent, ()) = tokio::join!(write_clipboard_effect(&mut writer, &text), receive);
        sent.unwrap();
    }

    #[test]
    fn paste_chunks_apply_once_when_the_final_chunk_arrives() {
        let mut owner = HeadlessOwner::new("end");

        let first = owner
            .apply(InputEvent::PasteChunk {
                text: "first ".to_string(),
                final_chunk: false,
            })
            .unwrap();
        let second = owner
            .apply(InputEvent::PasteChunk {
                text: "second ".to_string(),
                final_chunk: true,
            })
            .unwrap();

        assert_eq!(first.revision, 0);
        assert!(first.lines.is_empty());
        assert_eq!(second.revision, 1);
        assert_eq!(second.lines[0].text, "first second end");
    }

    #[test]
    fn oversized_pending_paste_is_rejected_and_cleared() {
        let mut owner = HeadlessOwner::new("end");
        owner.pending_paste = "x".repeat(MAX_PENDING_PASTE_BYTES);

        let error = owner
            .apply(InputEvent::PasteChunk {
                text: "x".to_string(),
                final_chunk: false,
            })
            .unwrap_err()
            .to_string();

        assert!(error.contains("detach paste exceeds"));
        assert!(owner.pending_paste.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stale_private_files_are_recreated_without_following_symlinks() {
        use std::os::unix::fs::{symlink, PermissionsExt as _};

        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("outside-token");
        std::fs::write(&target, "leave-me-alone").unwrap();
        let paths = SessionPaths::new(directory.path(), "stale").unwrap();
        symlink(&target, &paths.token).unwrap();
        std::fs::write(&paths.pid, "not-a-pid").unwrap();
        std::fs::set_permissions(&paths.pid, std::fs::Permissions::from_mode(0o666)).unwrap();

        let session = bind_session(directory.path(), "stale").unwrap();

        assert_eq!(std::fs::read_to_string(&target).unwrap(), "leave-me-alone");
        assert!(!std::fs::symlink_metadata(&session.paths.token)
            .unwrap()
            .file_type()
            .is_symlink());
        for path in [&session.paths.token, &session.paths.pid] {
            assert_eq!(
                std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_live_but_unrelated_pid_does_not_keep_a_stale_detach_socket_active() {
        let directory = tempfile::tempdir().unwrap();
        let paths = SessionPaths::new(directory.path(), "stale-owner").unwrap();
        let stale_listener = std::os::unix::net::UnixListener::bind(&paths.socket).unwrap();
        let unrelated_pid = nix::unistd::getppid().as_raw();
        assert_ne!(unrelated_pid, std::process::id() as i32);
        std::fs::write(&paths.token, "stale-token").unwrap();
        std::fs::write(&paths.pid, unrelated_pid.to_string()).unwrap();

        assert!(!session_is_active(directory.path(), "stale-owner").unwrap());
        let replacement = bind_session(directory.path(), "stale-owner").unwrap();
        assert!(session_is_active(directory.path(), "stale-owner").unwrap());

        drop(replacement);
        drop(stale_listener);
    }

    #[tokio::test]
    async fn clipboard_effect_survives_subsequent_paste_chunks_until_consumed() {
        let (client_stream, server_stream) = tokio::io::duplex(4096);
        let server = tokio::spawn(async move {
            let (reader, mut writer) = tokio::io::split(server_stream);
            let mut reader = BufReader::new(reader);
            let owner = HeadlessOwner::new("");
            assert!(matches!(
                read_frame(&mut reader).await.unwrap(),
                Some(ClientMessage::Connect { .. })
            ));
            write_frame(
                &mut writer,
                &ServerMessage::Connected {
                    protocol_version: IPC_PROTOCOL_VERSION,
                    render: owner.snapshot(None),
                    clipboard: crate::config::ClipboardConfig::default(),
                },
            )
            .await
            .unwrap();
            for chunk in 0..3 {
                let Some(ClientMessage::Input {
                    sequence,
                    event: InputEvent::PasteChunk { final_chunk, .. },
                }) = read_frame(&mut reader).await.unwrap()
                else {
                    panic!("expected paste chunk");
                };
                assert_eq!(final_chunk, chunk == 2);
                if chunk == 0 {
                    write_clipboard_effect(&mut writer, "background plugin copy 👻")
                        .await
                        .unwrap();
                }
                write_frame(
                    &mut writer,
                    &ServerMessage::Render {
                        sequence,
                        delta: owner.snapshot(None),
                    },
                )
                .await
                .unwrap();
            }
        });
        let mut client = HeadlessClient::connect(client_stream, None).await.unwrap();
        for chunk in 0..3 {
            client
                .input(InputEvent::PasteChunk {
                    text: "x".repeat(128 * 1024),
                    final_chunk: chunk == 2,
                })
                .await
                .unwrap();
        }
        assert_eq!(
            client.take_clipboard_write().as_deref(),
            Some("background plugin copy 👻")
        );
        assert!(client.take_clipboard_write().is_none());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn duplex_stream_accepts_input_and_returns_a_render_delta() {
        const DUPLEX_CAPACITY: usize = 4096;
        let owner = Arc::new(Mutex::new(HeadlessOwner::new("abc")));
        let (client_stream, server_stream) = tokio::io::duplex(DUPLEX_CAPACITY);
        let server_owner = Arc::clone(&owner);
        let server = tokio::spawn(async move {
            serve_connection(server_stream, server_owner).await.unwrap();
        });
        let mut client = HeadlessClient::connect(client_stream, /*last_revision*/ None)
            .await
            .unwrap();
        assert_eq!(client.initial_render.lines[0].text, "abc");

        let delta = client
            .input(InputEvent::Key {
                code: KeyCode::Character('λ'),
                modifiers: Vec::new(),
                key_kind: KeyKind::Press,
            })
            .await
            .unwrap();
        assert_eq!(delta.revision, 1);
        assert_eq!(
            delta.lines,
            [LinePatch {
                row: 0,
                text: "λabc".into(),
                spans: vec![StyledSpan {
                    text: "λabc".into(),
                    style: crate::theme::Style::default(),
                }],
            }]
        );
        assert_eq!(delta.cursor, (1, 0));

        drop(client);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn reconnect_at_current_revision_avoids_a_full_repaint() {
        const DUPLEX_CAPACITY: usize = 4096;
        const CURRENT_REVISION: u64 = 7;
        let owner = Arc::new(Mutex::new(HeadlessOwner::new("abc")));
        owner.lock().await.revision = CURRENT_REVISION;
        let (client_stream, server_stream) = tokio::io::duplex(DUPLEX_CAPACITY);
        let server_owner = Arc::clone(&owner);
        let server = tokio::spawn(async move {
            serve_connection(server_stream, server_owner).await.unwrap();
        });

        let client = HeadlessClient::connect(client_stream, Some(CURRENT_REVISION))
            .await
            .unwrap();
        assert!(client.initial_render.lines.is_empty());
        assert_eq!(client.initial_render.revision, CURRENT_REVISION);

        drop(client);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn heartbeat_returns_changes_produced_by_background_owner_work() {
        const DUPLEX_CAPACITY: usize = 4096;

        let owner = Arc::new(Mutex::new(HeadlessOwner::new("before")));
        let server_owner = Arc::clone(&owner);
        let (client_stream, server_stream) = tokio::io::duplex(DUPLEX_CAPACITY);
        let server = tokio::spawn(async move {
            serve_connection(server_stream, server_owner).await.unwrap();
        });
        let mut client = HeadlessClient::connect(client_stream, /*last_revision*/ None)
            .await
            .unwrap();
        owner
            .lock()
            .await
            .apply(InputEvent::Paste {
                text: "after ".to_string(),
            })
            .unwrap();

        let delta = client.heartbeat().await.unwrap();

        assert_eq!(delta.lines[0].text, "after before");
        drop(client);
        server.await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_socket_proves_the_local_ipc_boundary() {
        use tokio::net::{UnixListener, UnixStream};

        let socket = std::env::temp_dir().join(format!("red-detach-{}.sock", uuid::Uuid::new_v4()));
        let listener = UnixListener::bind(&socket).unwrap();
        let owner = Arc::new(Mutex::new(HeadlessOwner::new("ready")));
        let server_owner = Arc::clone(&owner);
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            serve_connection(stream, server_owner).await.unwrap();
        });

        let stream = UnixStream::connect(&socket).await.unwrap();
        let mut client = HeadlessClient::connect(stream, /*last_revision*/ None)
            .await
            .unwrap();
        let delta = client
            .input(InputEvent::Paste {
                text: "!".to_string(),
            })
            .await
            .unwrap();
        assert_eq!(delta.lines[0].text, "!ready");

        drop(client);
        server.await.unwrap();
        std::fs::remove_file(socket).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn production_editor_owner_survives_client_drop_and_reattach() {
        use std::os::unix::fs::PermissionsExt as _;

        use crate::{
            buffer::Buffer,
            config::Config,
            editor::{DetachedEditorCore, Editor},
            lsp::LspManager,
            plugin::host::ACTION_DISPATCHER,
            theme::Theme,
        };
        while ACTION_DISPATCHER.try_recv_request().is_some() {}
        let config = Config::from_user_toml_with_overrides("", &[]).unwrap();
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let editor = Editor::with_size(
            lsp,
            40,
            10,
            config,
            Theme::default(),
            vec![Buffer::new(None, "base\n".to_string())],
        )
        .unwrap();
        let core = DetachedEditorCore::new(editor).await.unwrap();
        let directory = tempfile::tempdir().unwrap();
        let session = bind_session(directory.path(), "work").unwrap();
        assert_eq!(
            std::fs::metadata(&session.paths.socket)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );

        let server = serve_editor_session(&session, core);
        let client = async {
            let mut first = connect_session(directory.path(), "work", None, (40, 10))
                .await
                .unwrap();
            let busy = match connect_session(directory.path(), "work", None, (40, 10)).await {
                Ok(_) => panic!("second client unexpectedly attached"),
                Err(error) => error,
            };
            assert!(busy.to_string().contains("already has an attached client"));
            first
                .input(InputEvent::Key {
                    code: KeyCode::Character('i'),
                    modifiers: Vec::new(),
                    key_kind: KeyKind::Press,
                })
                .await
                .unwrap();
            first
                .input(InputEvent::Paste {
                    text: "kept ".to_string(),
                })
                .await
                .unwrap();
            first
                .input(InputEvent::PasteChunk {
                    text: "must-not-cross-clients ".to_string(),
                    final_chunk: false,
                })
                .await
                .unwrap();
            first
                .input(InputEvent::Key {
                    code: KeyCode::Escape,
                    modifiers: Vec::new(),
                    key_kind: KeyKind::Press,
                })
                .await
                .unwrap();
            drop(first); // Simulate a terminal or SSH connection disappearing.
            tokio::time::sleep(Duration::from_millis(20)).await;

            let mut second = connect_session(directory.path(), "work", None, (40, 10))
                .await
                .unwrap();
            assert!(
                second
                    .initial_render
                    .lines
                    .iter()
                    .any(|line| line.text.contains("kept base")),
                "restored rows: {:?}",
                second.initial_render.lines
            );
            second
                .input(InputEvent::Key {
                    code: KeyCode::Character('i'),
                    modifiers: Vec::new(),
                    key_kind: KeyKind::Press,
                })
                .await
                .unwrap();
            let applied = second
                .input(InputEvent::PasteChunk {
                    text: "fresh ".to_string(),
                    final_chunk: true,
                })
                .await
                .unwrap();
            assert!(applied.lines.iter().any(|line| line.text.contains("fresh")));
            assert!(!applied
                .lines
                .iter()
                .any(|line| line.text.contains("must-not-cross-clients")));
            stop_session(directory.path(), "work").await.unwrap();
            drop(second);
        };
        let (server_result, ()) = tokio::join!(server, client);
        server_result.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn idle_editor_owner_accepts_authenticated_stop_control() {
        use crate::{
            buffer::Buffer,
            config::Config,
            editor::{DetachedEditorCore, Editor},
            lsp::LspManager,
            plugin::host::ACTION_DISPATCHER,
            theme::Theme,
        };
        while ACTION_DISPATCHER.try_recv_request().is_some() {}
        let config = Config::from_user_toml_with_overrides("", &[]).unwrap();
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let editor = Editor::with_size(
            lsp,
            40,
            10,
            config,
            Theme::default(),
            vec![Buffer::new(None, "idle\n".to_string())],
        )
        .unwrap();
        let core = DetachedEditorCore::new(editor).await.unwrap();
        let directory = tempfile::tempdir().unwrap();
        let session = bind_session(directory.path(), "idle").unwrap();

        let server = serve_editor_session(&session, core);
        let stop = async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            stop_session(directory.path(), "idle").await.unwrap();
        };
        let (server_result, ()) = tokio::join!(server, stop);

        server_result.unwrap();
    }
}
