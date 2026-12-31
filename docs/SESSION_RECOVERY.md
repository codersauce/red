# Session recovery

Starting `red` without file arguments reopens the last completed session for
the same working directory. This includes ordinary `[No Name]` buffers with
their text and undo history, open files, the active buffer, cursor positions,
viewports, and splits. Each working directory has its own session.

`:q` keeps scratchpads and still checks for unsaved changes to files. `:q!`
keeps scratchpads and discards file edits from the next automatic restore.
Red reopens named files from disk and drops their saved undo history when the
text has changed. If the session can't be saved, Red keeps the editor open and
shows the error.

Supplying files opens just those files. Quitting from that launch can add new
scratchpads to the saved session while preserving its existing buffers and
layout. If another editor owns the session, close it before retrying the quit,
or save your scratchpads as files. Older workspace layouts from the bundled
`session_restore` plugin are still recognized.

Red's core writes versioned recovery snapshots under `sessions/<owner>/latest.json` in the configuration directory. Each editor and named detached owner has an independent namespace, so concurrent sessions cannot replace one another's recovery point. If the last owner of a detached session left unsaved work, for example after a crash, the next `red --detach` with that name writes to a new folder and says that `red --resume` brings the old work back.

After a crash, the next normal start says "`red --resume` brings back unsaved text", in Revide with `revide --resume`. Red looks for such work in the background, so the start doesn't wait for it. The message stays away if the session is still open, if you ended it with `:q` or `:q!`, if the files already hold the text, if there is only an empty buffer without a name, or if an older version of Red wrote the session.

The message comes back at each start until you have resumed the text. To get rid of the message without keeping the text, run `red --resume` and quit with `:qa!`.

Run `red --resume` after a crash to restore the newest valid snapshot containing dirty buffers. Work from a crash comes before text that you discarded with `:q!`. Red falls back to the newest clean snapshot when no work is pending; legacy `sessions/latest.json` snapshots remain supported. An interactive resume continues the selected owner namespace so a subsequent clean save replaces the stale dirty recovery point. Recovery is deliberately separate from opening files: restored dirty contents remain in memory and Red never writes them to disk until an explicit save. SIGTERM, SIGHUP, and SIGINT also end Red in order: it gives the terminal back and writes a last snapshot first. Quitting a resumed session replaces the saved session of its directory, but keeps the scratchpads in it that the lost editor didn't have open. The next start without file arguments shows them again. A running editor owns its recovery session until it exits. If the newest session is open in another Red window, `red --resume` offers other unsaved work, or reports that the session is already open.

After each start, Red deletes old recovery folders in the background. It keeps the 20 newest, and every folder that another editor has open, that belongs to a detached session, or whose latest snapshot has unsaved work or can't be read. That includes scratchpads and edits you discarded with `:q!`. Versions before 0.17 didn't mark a folder as open, so their folders stay until nothing has been written for 30 days.

The snapshot includes open buffers and unsaved contents, the window tree and cursors, registers, marks, jumplist, per-buffer undo trees with attribution, and the agent conversation. It also holds the values that plugins stored, but those come back only if `preferences.json` is lost or damaged, or if saving them had failed. Otherwise that file is newer, and a value missing from it was deleted. New agent snapshots bind Red's clean structured transcript projection to a persisted Codex thread ID. On recovery, the Agent composer stays disabled until a replacement app-server rejoins that thread and reconciles the panel with the returned turns. Legacy flat transcripts and conversations whose Codex thread is missing are shown as archived context; their next prompt starts a visibly new session with bounded recovered context.

Each snapshot transaction holds a short-lived claim on a persistent `.snapshot.lock` in its owner directory. Another writer can retry after the claim is released. This protects rotation during a write. A running editor also holds `editor.lock` in that directory from its first snapshot or resume until it exits. The operating system releases it after a crash. The file holds a short note until you quit, which is how the next start recognizes a crash.

Snapshots use schema version 2. Older supported versions migrate through explicit defaults, while recovery may use a supported backup if the latest has a future version. Rotation checks both slots before discarding either and refuses to replace a recognized future version, including one with a changed JSON shape. Snapshot files are limited to 256 MiB so legitimate multi-buffer and undo histories remain recoverable while a corrupt file cannot exhaust memory; Unix loads use nonblocking, component-wise no-follow reads and reject symlinks, FIFOs, and other non-regular files. Each write uses a unique, create-new, owner-only temporary file, flushes it, rotates a valid latest generation, atomically renames the new generation, and flushes the containing directory on Unix. A corrupt or unsafe latest generation is never rotated over the last known-good snapshot; Red falls back safely and preserves that recovery point while repairing the latest slot. If only a buffer's undo history is inconsistent, Red keeps the snapshot with all its text and drops that history. Failed writes remove their temporary file. The editor skips unchanged periodic snapshots, performs disk reads and snapshot writes off the input loop, backs off failed attempts, writes at most once every five seconds while active, and writes once on clean exit; `RED_PERF=1` reports snapshot preparation as `session:snapshot`.

For file-backed buffers, the snapshot also records the disk contents seen at snapshot time. The editor fingerprints each backing file while freezing the buffer, then the worker performs a nonblocking, descriptor-relative no-follow read of regular files up to 8 MiB. Ordinary paths keep a single directory descriptor open; paths containing parent segments pin the required ancestors so symlinks and concurrent renames cannot redirect the read. The reader verifies identity, size, and timestamps before and after reading. A replaced, changed, oversized, or unsafe backing file has no trusted base and is reported as divergent on resume; resume uses the same fail-closed reader and includes a clear unreadable-file marker in the recovery diff. Any divergence is printed. A recovered buffer with unsaved edits remains untouched and is marked as a conflict at every resume until you save or discard it. A buffer without edits is loaded again from disk, as any open file is. This prevents crash recovery from overwriting work performed by another process.

The fault-injection suite covers failures after temporary-file sync and after generation rotation. Both leave a loadable previous generation. The snapshot root and owner directories use mode `0700`, and files use mode `0600`, on Unix.
