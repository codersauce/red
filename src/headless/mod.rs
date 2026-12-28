//! Versioned local IPC for detachable editor sessions.

use std::sync::Arc;
#[cfg(any(unix, test))]
use std::time::Duration;

#[cfg(any(unix, test))]
use std::rc::Rc;
#[cfg(unix)]
use std::{
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd},
    path::Path,
};

pub use crate::session_ipc::*;
use tokio::io::{AsyncRead, AsyncWrite, BufReader, ReadHalf, WriteHalf};

#[cfg(any(unix, test))]
use tokio::io::AsyncBufRead;
#[cfg(unix)]
use tokio::net::UnixStream;

/// How long a new client may find the previous one still connected. A process that is
/// ending can take a moment to close its connection.
#[cfg(unix)]
const ATTACHED_CLIENT_GRACE: Duration = Duration::from_millis(500);

/// How long a new client waits while the owner cleans up after the previous one, which
/// can take as long as the editor is busy. Clients give up after
/// [`CLIENT_HANDSHAKE_TIMEOUT`].
#[cfg(unix)]
const LEAVING_CLIENT_LIMIT: Duration = Duration::from_secs(3);

/// How long an attached client may take to hear that another one has stopped the session.
#[cfg(unix)]
const STOPPED_CLIENT_LIMIT: Duration = Duration::from_secs(1);

#[cfg(unix)]
enum Attachment {
    Free,
    /// Holds a second handle to the client's connection, to ask whether it is open.
    Attached(OwnedFd),
    /// The client is gone and the owner is about to clean up after it.
    Leaving,
}

/// Attaches a new client, waiting for a previous client that has already gone.
/// Returns `false` if another client is attached.
#[cfg(unix)]
async fn claim_attachment(
    attachment: &tokio::sync::watch::Sender<Attachment>,
    connection: BorrowedFd<'_>,
) -> std::io::Result<bool> {
    let started = tokio::time::Instant::now();
    let mut changes = attachment.subscribe();
    loop {
        // Look at the connection itself. The owner may not have read its end yet.
        let connected = match &*changes.borrow_and_update() {
            Attachment::Free => None,
            Attachment::Attached(client) => Some(!peer_has_closed(client.as_fd())?),
            Attachment::Leaving => Some(false),
        };
        let retry_at = match connected {
            None => {
                attachment.send_replace(Attachment::Attached(connection.try_clone_to_owned()?));
                return Ok(true);
            }
            Some(true) if started.elapsed() >= ATTACHED_CLIENT_GRACE => return Ok(false),
            Some(true) => tokio::time::Instant::now() + Duration::from_millis(10),
            Some(false) if started.elapsed() >= LEAVING_CLIENT_LIMIT => return Ok(false),
            Some(false) => started + LEAVING_CLIENT_LIMIT,
        };
        _ = tokio::time::timeout_at(retry_at, changes.changed()).await;
    }
}

/// Whether the other end of a socket is closed, even if there is still data to read.
#[cfg(unix)]
fn peer_has_closed(socket: BorrowedFd<'_>) -> std::io::Result<bool> {
    let mut poll = libc::pollfd {
        fd: socket.as_raw_fd(),
        // macOS reports a closed peer only to callers that ask for input.
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        // SAFETY: `poll` is one valid entry, and `socket` stays open during the call.
        if unsafe {
            libc::poll(&mut poll, 1, /*timeout*/ 0)
        } >= 0
        {
            return Ok(poll.revents & libc::POLLHUP != 0);
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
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
            let attachment = Rc::new(tokio::sync::watch::Sender::new(Attachment::Free));
            let (stop_sender, mut stop_receiver) = tokio::sync::mpsc::unbounded_channel();
            let mut background_interval = tokio::time::interval(Duration::from_millis(10));
            background_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    biased;
                    // The editor has saved its work and stopped already, by itself or for
                    // `red --stop`.
                    Some(()) = stop_receiver.recv() => {
                        // An attached client leaves once it has received its next render.
                        _ = tokio::time::timeout(
                            STOPPED_CLIENT_LIMIT,
                            attachment
                                .subscribe()
                                .wait_for(|attachment| matches!(attachment, Attachment::Free)),
                        )
                        .await;
                        session.withdraw();
                        core.lock().await.shutdown().await;
                        return Ok(());
                    }
                    accepted = session.listener.accept() => {
                        let (stream, _) = accepted?;
                        let core = Rc::clone(&core);
                        let attachment = Rc::clone(&attachment);
                        let token = session.token().to_string();
                        let stop_sender = stop_sender.clone();
                        tokio::task::spawn_local(async move {
                            if !claim_attachment(&attachment, stream.as_fd())
                                .await
                                .unwrap_or(false)
                            {
                                reject_busy_connection(stream, token, &core, stop_sender).await;
                                return;
                            }
                            let stop = serve_editor_connection(stream, &token, Rc::clone(&core))
                                .await
                                .unwrap_or(false);
                            attachment.send_replace(Attachment::Leaving);
                            let mut core = core.lock().await;
                            core.clear_pending_paste();
                            core.client_disconnected();
                            drop(core);
                            attachment.send_replace(Attachment::Free);
                            if stop {
                                _ = stop_sender.send(());
                            }
                        });
                    }
                    _ = background_interval.tick() => {
                        let mut core = core.lock().await;
                        if !core.stopped() {
                            core.tick().await?;
                        }
                        // Let an attached client receive the final render on its next poll.
                        if core.stopped() && matches!(*attachment.borrow(), Attachment::Free) {
                            session.withdraw();
                            core.shutdown().await;
                            return Ok(());
                        }
                    }
                }
            }
        })
        .await
}

#[cfg(any(unix, test))]
async fn serve_editor_connection(
    stream: impl AsyncRead + AsyncWrite + Unpin,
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
            return stop_for_client(&core, &mut writer).await;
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
        let (sequence, delta) = match message {
            ClientMessage::Input {
                sequence,
                event,
                clipboard,
            } => {
                let mut core = core.lock().await;
                let delta = input_with_client_clipboard(
                    &mut core,
                    event,
                    clipboard,
                    &mut reader,
                    &mut writer,
                )
                .await?;
                let clipboard_write = core.take_clipboard_write();
                drop(core);
                if let Some(text) = clipboard_write {
                    write_clipboard_effect(&mut writer, &text).await?;
                }
                (sequence, delta)
            }
            ClientMessage::Resize { columns, rows } => {
                validate_terminal_size(columns, rows)?;
                let delta = core.lock().await.resize(columns, rows).await?;
                (0, delta)
            }
            ClientMessage::ClipboardResult { message } => {
                anyhow::ensure!(message.len() <= 4096, "clipboard result message too large");
                let delta = core.lock().await.clipboard_result(message)?;
                (0, delta)
            }
            ClientMessage::Focus { focused } => {
                let delta = core.lock().await.focus(focused).await?;
                (0, delta)
            }
            ClientMessage::Heartbeat => {
                let mut core = core.lock().await;
                let delta = core.snapshot(Some(client_revision));
                let copy = core.take_clipboard_write();
                drop(core);
                if let Some(text) = copy {
                    write_clipboard_effect(&mut writer, &text).await?;
                }
                (0, delta)
            }
            ClientMessage::Detach => {
                write_frame(&mut writer, &ServerMessage::Detached).await?;
                return Ok(false);
            }
            ClientMessage::Stop => {
                if stop_for_client(&core, &mut writer).await? {
                    return Ok(true);
                }
                continue;
            }
            ClientMessage::Connect { .. } | ClientMessage::ClipboardReadResult { .. } => {
                write_frame(
                    &mut writer,
                    &ServerMessage::Error {
                        message: "connection is already initialized".to_string(),
                    },
                )
                .await?;
                continue;
            }
            ClientMessage::StopControl { .. } => {
                write_frame(
                    &mut writer,
                    &ServerMessage::Error {
                        message: "connection is already initialized".to_string(),
                    },
                )
                .await?;
                continue;
            }
        };
        client_revision = delta.revision;
        let stopped = core.lock().await.stopped();
        write_frame(
            &mut writer,
            &ServerMessage::Render {
                sequence,
                delta,
                stopped,
            },
        )
        .await?;
        if stopped {
            return Ok(true);
        }
        core.lock().await.mark_frame_presented(client_revision);
    }
}

/// Stops the editor and answers the client that asked for it. Returns `false` if the
/// session goes on, because its unsaved text would be lost.
#[cfg(any(unix, test))]
async fn stop_for_client(
    core: &tokio::sync::Mutex<crate::editor::DetachedEditorCore>,
    writer: &mut (impl AsyncWrite + Unpin),
) -> anyhow::Result<bool> {
    let result = core.lock().await.stop();
    let stopped = result.is_ok();
    let answer = match result {
        Ok(()) => ServerMessage::Stopped,
        Err(error) => ServerMessage::Error {
            message: format!(
                "the session was not stopped, because its unsaved text can't be kept for \
                 `red --resume`: {error}. Fix that and try again, or attach and save the text \
                 somewhere else. To end the session without the text, run `kill {}`",
                std::process::id()
            ),
        },
    };
    write_frame(writer, &answer).await?;
    Ok(stopped)
}

#[cfg(unix)]
async fn reject_busy_connection(
    stream: UnixStream,
    expected_token: String,
    core: &tokio::sync::Mutex<crate::editor::DetachedEditorCore>,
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
            if stop_for_client(core, &mut writer).await.unwrap_or(false) {
                _ = stop_sender.send(());
            }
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
///
/// The owner saves its work before it answers. If it can't, this fails and the session
/// goes on.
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
        CLIENT_RESPONSE_TIMEOUT,
        "detach IPC stop response timed out",
    )
    .await?
    {
        Some(ServerMessage::Stopped) => Ok(()),
        Some(ServerMessage::Error { message }) => anyhow::bail!(message),
        other => anyhow::bail!("unexpected stop response: {other:?}"),
    }
}

#[cfg(any(unix, test))]
async fn input_with_client_clipboard(
    core: &mut crate::editor::DetachedEditorCore,
    event: InputEvent,
    capabilities: Option<crate::clipboard::ClipboardCapabilities>,
    reader: &mut (impl AsyncBufRead + Unpin),
    writer: &mut (impl AsyncWrite + Unpin),
) -> anyhow::Result<RenderDelta> {
    let (requests, mut reads) = tokio::sync::mpsc::unbounded_channel();
    let input = core.input_with_clipboard_reader(event, requests, capabilities);
    tokio::pin!(input);
    loop {
        tokio::select! {
            result = &mut input => return result,
            Some(request) = reads.recv() => {
                use crate::clipboard::ClipboardOperation;
                let message = match request.operation {
                    ClipboardOperation::ReadSystem => ServerMessage::ClipboardRead,
                    ClipboardOperation::ReadPrimary => ServerMessage::PrimaryRead,
                    ClipboardOperation::Write(target, text) => {
                        use base64::Engine;
                        ServerMessage::RegisterWrite { target, base64: base64::engine::general_purpose::STANDARD.encode(text) }
                    }
                };
                write_frame(writer, &message).await?;
                let response = read_frame_with_timeout(reader, Duration::from_secs(3), "clipboard client response timed out").await?;
                let Some(ClientMessage::ClipboardReadResult { result }) = response else { anyhow::bail!("expected clipboard response"); };
                match &result {
                    Ok(Some(text)) => anyhow::ensure!(text.len() <= crate::clipboard::MAX_CLIPBOARD_BYTES, "clipboard read exceeds 1 MiB"),
                    Err(message) => anyhow::ensure!(message.len() <= 4096, "clipboard read error too large"),
                    _ => {}
                }
                let _ = request.reply.send(result);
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

/// Request/response client for a single attached terminal.
pub struct HeadlessClient<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    reader: BufReader<ReadHalf<S>>,
    writer: WriteHalf<S>,
    next_sequence: u64,
    stopped: bool,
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
            stopped: false,
            initial_render: render,
            clipboard_config,
            clipboard_write: None,
        })
    }

    /// Whether the owner confirmed shutdown in its last render.
    pub fn stopped(&self) -> bool {
        self.stopped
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
        let sequence = self.send_input(event, None).await?;
        self.expect_render(sequence, None, &mut provider, &mut std::io::sink())
            .await
    }

    /// Service clipboard requests only while the owner is executing this input.
    pub async fn input_with_provider(
        &mut self,
        event: InputEvent,
        clipboard: &mut dyn crate::clipboard::ClipboardProvider,
    ) -> anyhow::Result<RenderDelta> {
        self.input_with_provider_and_output(event, clipboard, &mut std::io::stdout())
            .await
    }

    pub async fn input_with_provider_and_output(
        &mut self,
        event: InputEvent,
        clipboard: &mut dyn crate::clipboard::ClipboardProvider,
        output: &mut impl std::io::Write,
    ) -> anyhow::Result<RenderDelta> {
        let capabilities = Some(crate::clipboard::ClipboardCapabilities {
            primary: clipboard.primary_selection(),
            system_write_only: clipboard.uses_saved_yank(),
        });
        let sequence = self.send_input(event, capabilities).await?;
        self.expect_render(sequence, capabilities, clipboard, output)
            .await
    }

    async fn send_input(
        &mut self,
        event: InputEvent,
        capabilities: Option<crate::clipboard::ClipboardCapabilities>,
    ) -> anyhow::Result<u64> {
        let sequence = self.next_sequence;
        self.next_sequence = self.next_sequence.saturating_add(1);
        write_frame(
            &mut self.writer,
            &ClientMessage::Input {
                sequence,
                event,
                clipboard: capabilities,
            },
        )
        .await?;
        Ok(sequence)
    }

    async fn expect_render(
        &mut self,
        sequence: u64,
        capabilities: Option<crate::clipboard::ClipboardCapabilities>,
        clipboard: &mut dyn crate::clipboard::ClipboardProvider,
        output: &mut impl std::io::Write,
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
                Some(ServerMessage::PrimaryRead) => {
                    anyhow::ensure!(
                        capabilities.is_some_and(
                            |c| c.primary == crate::clipboard::PrimarySelection::ReadWrite
                        ),
                        "primary clipboard read was not advertised"
                    );
                    write_frame(
                        &mut self.writer,
                        &clipboard_read_result(clipboard.read_primary().await),
                    )
                    .await?;
                }
                Some(ServerMessage::RegisterWrite { target, base64 }) => {
                    use base64::Engine;
                    anyhow::ensure!(
                        capabilities
                            .is_some_and(|c| target == crate::clipboard::ClipboardTarget::System
                                || c.primary != crate::clipboard::PrimarySelection::Unavailable),
                        "clipboard write was not advertised"
                    );
                    let text = String::from_utf8(
                        base64::engine::general_purpose::STANDARD.decode(base64)?,
                    )?;
                    anyhow::ensure!(
                        text.len() <= crate::clipboard::MAX_CLIPBOARD_BYTES,
                        "clipboard write exceeds 1 MiB"
                    );
                    let delivery = match target {
                        crate::clipboard::ClipboardTarget::Primary => {
                            clipboard.copy_primary(&text, output).await
                        }
                        crate::clipboard::ClipboardTarget::System => {
                            clipboard.copy(&text, output).map(|_| ())
                        }
                    }
                    .map(|_| None);
                    write_frame(&mut self.writer, &clipboard_read_result(delivery)).await?;
                }
                Some(ServerMessage::ClipboardRead) => {
                    let message = clipboard_read_result(clipboard.read_text().await);
                    write_frame(&mut self.writer, &message).await?;
                }
                Some(ServerMessage::Render {
                    sequence: response_sequence,
                    delta,
                    stopped,
                }) if response_sequence == sequence => {
                    anyhow::ensure!(!copy_in_progress, "incomplete clipboard effect");
                    self.stopped = stopped;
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
            CLIENT_RESPONSE_TIMEOUT,
            "detach IPC stop response timed out",
        )
        .await?
        {
            Some(ServerMessage::Stopped) => Ok(()),
            Some(ServerMessage::Error { message }) => anyhow::bail!(message),
            other => anyhow::bail!("unexpected stop response: {other:?}"),
        }
    }

    async fn expect_control_render(&mut self) -> anyhow::Result<RenderDelta> {
        self.expect_render(
            0,
            None,
            &mut crate::clipboard::DisabledClipboardProvider,
            &mut std::io::sink(),
        )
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
    fn legacy_input_omits_register_clipboard_capabilities() {
        let legacy = serde_json::json!({"type":"input", "sequence":7, "event":{"kind":"paste", "text":"abc"}});
        let event: ClientMessage = serde_json::from_value(legacy.clone()).unwrap();
        assert!(matches!(
            event,
            ClientMessage::Input {
                clipboard: None,
                ..
            }
        ));
        assert_eq!(serde_json::to_value(event).unwrap(), legacy);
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

    async fn owner(text: &str) -> crate::editor::DetachedEditorCore {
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
            vec![Buffer::new(None, format!("{text}\n"))],
        )
        .unwrap();
        DetachedEditorCore::new(editor).await.unwrap()
    }

    fn press(c: char) -> InputEvent {
        InputEvent::Key {
            code: KeyCode::Character(c),
            modifiers: Vec::new(),
            key_kind: KeyKind::Press,
        }
    }

    fn chunk(text: &str, final_chunk: bool) -> InputEvent {
        InputEvent::PasteChunk {
            text: text.to_owned(),
            final_chunk,
        }
    }

    fn has_text(render: &RenderDelta, text: &str) -> bool {
        render.lines.iter().any(|row| row.text.contains(text))
    }

    #[tokio::test]
    async fn paste_chunks_apply_once_when_the_final_chunk_arrives() {
        let mut owner = owner("end").await;
        let insert = owner.input(press('i')).await.unwrap();
        let first = owner.input(chunk("first ", false)).await.unwrap();
        let second = owner.input(chunk("second ", true)).await.unwrap();
        assert_eq!(first.revision, insert.revision);
        assert!(first.lines.is_empty());
        assert_eq!(second.revision, first.revision + 1);
        assert_eq!(second.cursor.0, insert.cursor.0 + "first second ".len());
        assert!(has_text(&second, "first second end"));
    }

    #[tokio::test]
    async fn oversized_pending_paste_is_rejected_and_cleared() {
        let mut owner = owner("end").await;
        owner.input(press('i')).await.unwrap();
        owner
            .input(InputEvent::PasteChunk {
                text: "x".repeat(MAX_PENDING_PASTE_BYTES),
                final_chunk: false,
            })
            .await
            .unwrap();
        let error = owner
            .input(chunk("x", false))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("detach paste exceeds"));
        let applied = owner.input(chunk("fresh ", true)).await.unwrap();
        assert!(has_text(&applied, "fresh end"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_second_owner_cannot_replace_incomplete_rendezvous_files() {
        let directory = tempfile::tempdir().unwrap();
        let owner = bind_session(directory.path(), "writing-pid").unwrap();
        // Reproduce the observable interval between binding and publishing the PID.
        std::fs::remove_file(&owner.paths.pid).unwrap();
        assert!(bind_session(directory.path(), "writing-pid").is_err());
        assert_eq!(
            std::fs::read_to_string(&owner.paths.token).unwrap(),
            owner.token()
        );
        assert!(UnixStream::connect(&owner.paths.socket).await.is_ok());
        drop(owner);
        let retry = bind_session(directory.path(), "writing-pid").unwrap();
        assert!(UnixStream::connect(&retry.paths.socket).await.is_ok());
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
            let render = RenderDelta {
                revision: 0,
                lines: Vec::new(),
                cursor: (0, 0),
                cursor_state: None,
            };
            assert!(matches!(
                read_frame(&mut reader).await.unwrap(),
                Some(ClientMessage::Connect { .. })
            ));
            write_frame(
                &mut writer,
                &ServerMessage::Connected {
                    protocol_version: IPC_PROTOCOL_VERSION,
                    render: render.clone(),
                    clipboard: crate::config::ClipboardConfig::default(),
                },
            )
            .await
            .unwrap();
            for chunk in 0..3 {
                let Some(ClientMessage::Input {
                    sequence,
                    event: InputEvent::PasteChunk { final_chunk, .. },
                    ..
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
                        delta: render.clone(),
                        stopped: false,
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
    async fn duplex_stream_tracks_edits_background_frames_and_reconnects() {
        let owner = Rc::new(tokio::sync::Mutex::new(owner("abc").await));
        let (client, server) = tokio::io::duplex(4096);
        let interact = async {
            let mut client = HeadlessClient::connect_session(client, "token", None, (40, 10), true)
                .await
                .unwrap();
            assert!(has_text(&client.initial_render, "abc"));
            let insert = client.input(press('i')).await.unwrap();
            let edit = client.input(press('λ')).await.unwrap();
            assert_eq!(edit.revision, insert.revision + 1);
            let row = edit
                .lines
                .iter()
                .find(|row| row.text.contains("λabc"))
                .unwrap();
            assert_eq!(
                row.spans
                    .iter()
                    .map(|span| span.text.as_str())
                    .collect::<String>(),
                row.text
            );
            assert_eq!(edit.cursor, (insert.cursor.0 + 1, insert.cursor.1));
            assert!(edit.cursor_state.is_some());

            owner
                .lock()
                .await
                .input(chunk("after ", true))
                .await
                .unwrap();
            let refreshed = client.heartbeat().await.unwrap();
            assert!(has_text(&refreshed, "λafter abc"));
            assert!(client.heartbeat().await.unwrap().lines.is_empty());
            refreshed.revision
        };
        let (stop, revision) = tokio::join!(
            serve_editor_connection(server, "token", owner.clone()),
            interact
        );
        assert!(!stop.unwrap());

        let (client, server) = tokio::io::duplex(4096);
        let reconnect = async {
            let client =
                HeadlessClient::connect_session(client, "token", Some(revision), (40, 10), true)
                    .await
                    .unwrap();
            assert_eq!(client.initial_render.revision, revision);
            assert!(client.initial_render.lines.is_empty());
        };
        let (stop, ()) = tokio::join!(serve_editor_connection(server, "token", owner), reconnect);
        assert!(!stop.unwrap());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_name_is_free_only_when_its_owner_is_gone() {
        const SHORT: Duration = Duration::from_millis(30);
        let directory = tempfile::tempdir().unwrap();
        let directory = directory.path();
        // Nobody has ever used it.
        wait_for_free_session(directory, "work", SHORT)
            .await
            .unwrap();
        let session = bind_session(directory, "work").unwrap();

        let refused = wait_for_free_session(directory, "work", CLIENT_RESPONSE_TIMEOUT)
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("already running"), "{refused}");
        assert!(!wait_for_session_end(directory, "work", SHORT)
            .await
            .unwrap());

        session.withdraw();
        let ending = wait_for_free_session(directory, "work", SHORT)
            .await
            .unwrap_err();
        assert!(ending.to_string().contains("still ending"), "{ending}");
        let end = async {
            tokio::time::sleep(SHORT).await;
            drop(session);
        };
        let (free, ended, ()) = tokio::join!(
            wait_for_free_session(directory, "work", CLIENT_RESPONSE_TIMEOUT),
            wait_for_session_end(directory, "work", CLIENT_RESPONSE_TIMEOUT),
            end
        );
        free.unwrap();
        assert!(ended.unwrap());
        bind_session(directory, "work").unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn production_editor_owner_survives_client_drop_and_reattach() {
        use std::os::unix::fs::PermissionsExt as _;

        let core = owner("base").await;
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
            drop(first); // Simulate a terminal or SSH connection disappearing.

            // The owner may not have noticed yet, but the session is not busy.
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
    async fn a_new_client_waits_only_for_a_client_that_has_gone() {
        let (mut client, owner_end) = std::os::unix::net::UnixStream::pair().unwrap();
        let attachment = tokio::sync::watch::Sender::new(Attachment::Attached(
            owner_end.try_clone().unwrap().into(),
        ));
        let claim = || claim_attachment(&attachment, owner_end.as_fd());
        assert!(!claim().await.unwrap(), "the first client is still there");

        // The owner still has input to read, so it has not noticed that the client left.
        std::io::Write::write_all(&mut client, b"input").unwrap();
        drop(client);
        let leave = async {
            for next in [Attachment::Leaving, Attachment::Free] {
                tokio::time::sleep(Duration::from_millis(20)).await;
                attachment.send_replace(next);
            }
        };
        // The connection of the client that takes over is open.
        let (_next_client, next_end) = std::os::unix::net::UnixStream::pair().unwrap();
        let next = || claim_attachment(&attachment, next_end.as_fd());
        let (first, second, ()) = tokio::join!(next(), next(), leave);
        assert!(
            first.unwrap() ^ second.unwrap(),
            "exactly one waiting client is attached"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn idle_editor_owner_accepts_authenticated_stop_control() {
        let core = owner("idle").await;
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
