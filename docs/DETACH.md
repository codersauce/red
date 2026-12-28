# Detachable sessions

On Linux and macOS, Red can keep the editor, unsaved buffers, LSP servers, plugins, and
running Codex app-server process alive after a terminal or SSH connection disappears.
Asynchronous `:!` shell commands and ranged filters such as `:%!sort` are also
owned by the live session and continue after an attached terminal disconnects.
Successful filters update their original buffer safely; reconnect to inspect
the result or shell output in `:messages`.

Start a named session and open files normally:

```shell
red --detach=refactor src/main.rs
```

The current terminal attaches immediately. Press `Ctrl-\` to leave the TUI while the
owner continues in the background. Reconnect from any terminal on the same machine:

```shell
red --attach refactor
```

Stop the owner explicitly when finished:

```shell
red --stop refactor
```

The command returns when the owner has saved its work and ended, so you can use the
name again at once. If the owner needs more than 10 seconds, the command says so and
fails. `red --detach` also waits for an owner that is just ending, for example after `:q`.

If the session has unsaved text and can't write it to its recovery snapshot, for example
because the disk is full, `red --stop` names the reason and fails, and the session goes on.
Make room and stop it again, or attach and save the text somewhere else. The message also
names the `kill` command that ends the session without the text.

Use `red --detach src/main.rs` to open a file in the `default` session. Named sessions
use the unambiguous `--detach=SESSION` form so the first file is never parsed as a
session name. Only one TUI may attach to a session at a time. Sessions are local to the
current OS user: Red uses a private Unix socket and reconnect token, and does not
expose a TCP port.

The attach protocol is version 5. It preserves native mouse clicks, scrolling,
and pane or editor-divider dragging, including immediate, theme-aware highlight
and release frames. It chunks large bracketed pastes into one editor transaction
and sends only changed frame rows during ordinary input. The attached terminal
forwards light and dark appearance reports to the owner. Each attachment starts
with an unknown appearance until the terminal reports it.
Frames are capped at 2 MiB, pending paste is capped at
16 MiB and cleared on disconnect, terminal dimensions are capped at 12,288 cells
before allocation, and stalled handshakes/reads/writes time out. Stop an older
owner before attaching a version-5 client; protocol versions are intentionally not
mixed across a running session.

Clipboard delivery belongs to the current terminal attachment. Yanks are sent as
one-time effects, separately from render frames, and never replay on reconnect.
Clipboard reads occur when an edit needs them. In Helix mode, clients can also
acknowledge system and primary register writes before the owner edits the document.
OSC 52 and tmux reuse saved yanks for `p`. Use your terminal's paste shortcut
to insert client-side clipboard text over SSH. See [Clipboard](CLIPBOARD.md).

Detach and crash recovery solve different failures. A client or SSH disconnect leaves
the live owner and agent process running. If the owner itself crashes or the machine
restarts, use `red --resume` to load the latest atomic snapshot; see
[`SESSION_RECOVERY.md`](SESSION_RECOVERY.md). A restored Codex process is always new;
Red uses the snapshotted thread ID to rejoin its persisted conversation before enabling
follow-ups.

Windows supports `red --resume` but not detach/attach in this release. Named-pipe support
is deferred; Red reports this limitation directly instead of silently falling back to an
insecure or unsupported transport.

## SSH acceptance check

For release verification on a real host:

1. SSH to the host and run `red --detach=ssh-check <file>`.
2. Start an agent session and a task long enough to outlive the connection.
3. Terminate the SSH transport without using `Ctrl-\`.
4. Open a new SSH connection and run `red --attach ssh-check`.
5. Confirm the agent output continued, accepted edits retain session/turn attribution,
   and a clean older transaction can be selectively reverted.
6. Run `red --stop ssh-check`.

The automated `tests/detach.rs` fixture records the live Codex PID and verifies that
the same process survives a dropped client and reattach. The manual check adds the real
SSH daemon and terminal-hangup boundary.
