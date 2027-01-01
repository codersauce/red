//! Crash-safe, core-owned editor session snapshots.

use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Write as _},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};

#[cfg(not(unix))]
use std::fs::OpenOptions;
#[cfg(any(unix, windows))]
use std::path::Component;

use serde::{Deserialize, Serialize};

mod abandoned;
pub(crate) mod cleanup;
mod generation;
use generation::{LATEST, PREVIOUS};
mod later_agent;
pub use later_agent::LaterAgent;
mod workspace;
pub use workspace::WorkspaceSession;

use crate::{
    agent_conversation::AgentConversationSnapshot,
    editing::Content,
    plugin::PanelManagerSnapshot,
    private_storage::WorkspaceLock,
    undo::{TextPosition, UndoHistory},
    window::WindowManagerSnapshot,
};

/// Schema version written into every persisted [`SessionSnapshot`].
///
/// Readers reject snapshots with newer or otherwise unsupported versions
/// rather than attempting a partial recovery.
pub const SESSION_SCHEMA_VERSION: u32 = 2;
/// Held by a running editor. See [`SessionStore::mark_open`] for its content.
const EDITOR_LOCK: &str = "editor.lock";
const MAX_SESSION_DISK_CONTENT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SESSION_SNAPSHOT_BYTES: u64 = 256 * 1024 * 1024;
static NEXT_TEMPORARY_SNAPSHOT_ID: AtomicU64 = AtomicU64::new(1);

#[cfg(unix)]
pub(crate) use crate::file_io::unix::FileFingerprint as SessionDiskFingerprint;
#[cfg(unix)]
use crate::file_io::unix::{open_at, open_or_create_child, Open};

#[cfg(not(unix))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SessionDiskFingerprint {
    len: u64,
    #[cfg(windows)]
    volume_serial: u64,
    #[cfg(windows)]
    file_id: [u8; 16],
    #[cfg(windows)]
    created: i64,
    #[cfg(windows)]
    modified: i64,
    #[cfg(windows)]
    changed: i64,
    #[cfg(windows)]
    attributes: u32,
    #[cfg(all(not(unix), not(windows)))]
    modified: Option<std::time::SystemTime>,
}

/// Tells a folder's saved sessions apart. A generation alone can come round again, after a
/// damaged file or a deleted folder. All zero if the folder had none.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSessionId {
    generation: u64,
    saved_at_ms: u64,
}

impl SavedSessionId {
    fn of(saved: Option<&SessionSnapshot>) -> Self {
        saved.map_or_else(Self::default, |saved| Self {
            generation: saved.generation,
            saved_at_ms: saved.saved_at_ms,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
/// Complete editor-owned state needed to recover a crashed session.
///
/// This is a durable format, not an internal cache. New optional state must
/// use Serde defaults so snapshots from earlier Red versions remain readable.
pub struct SessionSnapshot {
    /// On-disk schema version.
    pub version: u32,
    /// Monotonically increasing write generation within this store.
    #[serde(default)]
    pub generation: u64,
    /// Working directory in effect when the snapshot was captured.
    pub cwd: String,
    /// The folder's saved session that this editor had opened. `None` if quitting must not
    /// simply replace the saved session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_session: Option<SavedSessionId>,
    /// Wall-clock capture time, in Unix epoch milliseconds.
    pub saved_at_ms: u64,
    /// Buffers in editor index order.
    pub buffers: Vec<SessionBufferSnapshot>,
    /// Index of the buffer that was active at capture time.
    pub current_buffer_index: usize,
    /// Split tree, focused window, and per-window view state.
    pub window_layout: WindowManagerSnapshot,
    /// Plugin pane shells and editor-owned interaction state, keyed by stable IDs.
    #[serde(default)]
    pub panels: PanelManagerSnapshot,
    /// Named editor registers.
    #[serde(default)]
    pub registers: HashMap<char, Content>,
    /// Jump-list entries in traversal order.
    #[serde(default)]
    pub jumps: Vec<SessionJump>,
    /// Current position in [`Self::jumps`].
    #[serde(default)]
    pub jump_index: usize,
    /// Per-window jumplists in split-tree order.
    #[serde(default)]
    pub window_jumps: Vec<SessionWindowJumps>,
    /// Buffer-local marks.
    #[serde(default)]
    pub local_marks: Vec<SessionMark>,
    /// Cross-buffer marks.
    #[serde(default)]
    pub global_marks: Vec<SessionMark>,
    /// Editor-managed special marks.
    #[serde(default)]
    pub special_marks: Vec<SessionMark>,
    /// Buffer-local metadata needed to reconstruct the last Visual selection.
    #[serde(default)]
    pub last_visual_selections: Vec<SessionVisualSelection>,
    /// Human-readable agent transcript retained across recovery.
    #[serde(default)]
    pub agent_transcript: Option<String>,
    /// Persisted Codex thread binding and Red's clean model-visible projection.
    #[serde(default)]
    pub agent_conversation: Option<AgentConversationSnapshot>,
    /// Only in the file: the conversation of an agent that Red 0.18 doesn't know.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "later_agent::read"
    )]
    pub later_agent: Option<LaterAgent>,
    /// Source-linked inline questions and results, independent of provider threads.
    #[serde(default)]
    pub inline_history: crate::inline_history::InlineHistory,
    /// Legacy proposal payload accepted for backward-compatible loading and discarded.
    #[serde(default, rename = "agent_workspace", skip_serializing)]
    pub legacy_agent_workspace: Option<serde_json::Value>,
    /// Legacy compatibility flag. New snapshots derive resumability from the
    /// presence of [`Self::agent_conversation`].
    #[serde(default)]
    pub agent_session_resumable: bool,
    /// Opaque plugin-owned values co-snapshotted with buffers and undo history.
    ///
    /// Red preserves unknown keys so uninstalling or temporarily disabling a plugin
    /// never destroys its recovery payload.
    #[serde(default)]
    pub plugin_extensions: HashMap<String, serde_json::Value>,
    /// Whether the last write of these values to the preferences had failed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plugin_extensions_unsaved: bool,
    /// Unknown top-level fields retained for manifest-declared plugin migrations.
    #[serde(default, flatten)]
    pub legacy_extensions: std::collections::BTreeMap<String, serde_json::Value>,
}

impl SessionSnapshot {
    pub(crate) fn editor_view(
        cwd: String,
        buffers: Vec<SessionBufferSnapshot>,
        current_buffer_index: usize,
        window_layout: WindowManagerSnapshot,
        panels: PanelManagerSnapshot,
    ) -> Self {
        Self {
            version: SESSION_SCHEMA_VERSION,
            generation: 0,
            opened_session: None,
            cwd,
            saved_at_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| {
                    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
                }),
            buffers,
            current_buffer_index,
            window_layout,
            panels,
            registers: HashMap::new(),
            jumps: Vec::new(),
            jump_index: 0,
            window_jumps: Vec::new(),
            local_marks: Vec::new(),
            global_marks: Vec::new(),
            special_marks: Vec::new(),
            last_visual_selections: Vec::new(),
            agent_transcript: None,
            agent_conversation: None,
            later_agent: None,
            inline_history: Default::default(),
            legacy_agent_workspace: None,
            agent_session_resumable: false,
            plugin_extensions: HashMap::new(),
            plugin_extensions_unsaved: false,
            legacy_extensions: Default::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
/// Recoverable state for one editor buffer.
///
/// Cursor coordinates use Red's character-column convention. `disk_contents`
/// records the trusted disk base used for recovery divergence detection; it is
/// intentionally distinct from the possibly dirty in-memory `contents`.
pub struct SessionBufferSnapshot {
    /// Stable buffer index referenced by windows and marks.
    pub index: usize,
    /// Canonical file path, or `None` for an unnamed buffer.
    pub path: Option<String>,
    /// Directory buffers are re-enumerated on restore, never compared to disk as text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,
    /// Full in-memory text at capture time.
    pub contents: String,
    /// Last loaded or successfully saved text, independent of later disk changes.
    /// Older dirty snapshots may not have a trustworthy saved baseline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_contents: Option<String>,
    /// Whether the in-memory text differed from its saved state.
    pub dirty: bool,
    /// Buffer revision used to correlate derived state.
    pub revision: u64,
    /// Cursor character column.
    pub cursor_x: usize,
    /// Zero-based cursor line.
    pub cursor_y: usize,
    /// First buffer line visible in the viewport.
    pub viewport_top: usize,
    /// Branching undo history associated with this text.
    pub undo_history: UndoHistory,
    /// Disk text observed when the snapshot was captured.
    #[serde(default)]
    pub disk_contents: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
/// One jump-list destination persisted in a session snapshot.
pub struct SessionJump {
    /// Destination path, or `None` for an unnamed buffer.
    pub file: Option<String>,
    /// Character column.
    pub x: usize,
    /// Zero-based line.
    pub y: usize,
    /// Saved buffer index, which distinguishes unnamed buffers.
    #[serde(default)]
    pub buffer_index: Option<usize>,
    /// Absolute Unicode scalar position used by edit-tracked jump entries.
    #[serde(default)]
    pub char_index: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
/// One window's durable jumplist state.
pub struct SessionWindowJumps {
    /// Window position in split-tree traversal order.
    pub window_index: usize,
    /// Jump destinations in traversal order.
    pub jumps: Vec<SessionJump>,
    /// Current position in [`Self::jumps`].
    pub jump_index: usize,
    /// Destination used by the previous-context mark in this window.
    #[serde(default)]
    pub previous_context: Option<SessionJump>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
/// Determines which side of an insertion a restored mark follows.
pub enum SessionAnchorAffinity {
    /// Keep the mark before text inserted exactly at its anchor.
    Left,
    /// Move the mark after text inserted exactly at its anchor.
    Right,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
/// Durable representation of an editor mark.
pub struct SessionMark {
    /// Register-like mark name.
    pub name: char,
    /// Buffer index used when the mark was captured.
    pub buffer_index: usize,
    /// File fallback for resolving the mark if buffer indices change.
    pub file: Option<String>,
    /// Character offset used by edit-aware anchor restoration.
    pub char_index: usize,
    /// Line-and-column fallback for older or degraded recovery paths.
    pub fallback: TextPosition,
    /// Insertion-side behavior at the exact anchor.
    pub affinity: SessionAnchorAffinity,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
/// Visual selection shape retained across session recovery.
pub enum SessionVisualMode {
    /// Characterwise selection.
    Character,
    /// Linewise selection.
    Line,
    /// Rectangular selection.
    Block,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
/// Durable metadata paired with the `<` and `>` special marks.
pub struct SessionVisualSelection {
    /// Buffer index used when the selection was captured.
    pub buffer_index: usize,
    /// Shape of the previous Visual selection.
    pub mode: SessionVisualMode,
    /// Whether the selection anchor is the earlier `<` endpoint.
    pub anchor_at_start: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// Difference between a snapshot's disk base and the file now on disk.
pub struct RecoveryDivergence {
    /// File whose current contents no longer match the captured base.
    pub path: String,
    /// Unified diff from the captured disk base to the current file.
    pub diff: String,
}

#[derive(Debug, Clone)]
/// Crash-safe rotating store for session snapshots.
///
/// Writes use a synced temporary file and retain one last-known-good
/// generation. Owner-scoped stores additionally confine access beneath a
/// validated namespace directory.
pub struct SessionStore {
    directory: PathBuf,
    namespace_root: Option<PathBuf>,
    /// Set for a running editor, which owns its directory from its first write
    /// or resume until the last clone drops. Other writers claim one rotation.
    editor_claim: Option<Arc<Mutex<Option<WorkspaceLock>>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[doc(hidden)]
pub enum SnapshotFault {
    None,
    AfterTempSync,
    AfterRotate,
}

impl SessionStore {
    /// Creates a store rooted directly at `directory`.
    #[must_use]
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            namespace_root: None,
            editor_claim: None,
        }
    }

    /// Creates an owner-scoped store beneath `directory`.
    ///
    /// `owner` is restricted to a single safe path component. The root must
    /// not be a symlink.
    pub fn for_owner(directory: impl AsRef<Path>, owner: &str) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !owner.is_empty()
                && owner != "."
                && owner != ".."
                && owner
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric() || "-_.".contains(character)),
            "session snapshot owner may contain only letters, numbers, dash, underscore, and dot"
        );
        let directory = directory.as_ref();
        if let Ok(metadata) = fs::symlink_metadata(directory) {
            anyhow::ensure!(
                !metadata.file_type().is_symlink(),
                "session snapshot root must not be a symlink"
            );
        }
        Ok(Self {
            directory: directory.join(owner),
            namespace_root: Some(directory.to_path_buf()),
            editor_claim: None,
        })
    }

    /// Keeps other editors out of this store while the returned store is alive.
    #[must_use]
    pub fn for_editor(mut self) -> Self {
        self.editor_claim = Some(Arc::default());
        self
    }

    /// Claims the store for the owner of the detached session `session`.
    ///
    /// Every start of a session uses the same store, so an owner that crashed
    /// leaves its unsaved work where the next one writes. That work stays, and
    /// the new owner gets a store of its own. Returns true if there is such
    /// work and it can be resumed.
    pub fn for_detached_owner(
        directory: impl AsRef<Path>,
        session: &str,
    ) -> anyhow::Result<(Self, bool)> {
        let directory = directory.as_ref();
        let store = Self::for_owner(directory, &format!("detached-{session}"))?.for_editor();
        // The claim comes first, so nobody can write or resume after the check.
        let claimed = SnapshotWriteDirectory::open(&store)
            .and_then(|directory| store.claim_for_editor(&directory))
            .unwrap_or_else(|error| {
                crate::log!("Could not use the last recovery folder of {session}: {error}");
                false
            });
        let left_unsaved_work = match store.load_optional() {
            _ if !claimed => false,
            Ok(Some(snapshot)) if has_unsaved_work(&snapshot) => true,
            Ok(_) => return Ok((store, false)),
            // It may hold unsaved work, but Red can't open it.
            Err(error) => {
                crate::log!("Kept the last recovery folder of {session}: {error}");
                false
            }
        };
        Ok((Self::for_new_editor(directory)?, left_unsaved_work))
    }

    /// Creates a store that no other editor uses. The cleanup knows its name.
    pub(crate) fn for_new_editor(directory: impl AsRef<Path>) -> anyhow::Result<Self> {
        let owner = format!("editor-{}", uuid::Uuid::new_v4());
        Ok(Self::for_owner(directory, &owner)?.for_editor())
    }

    /// Claims and loads the preferred snapshot that no running editor owns.
    ///
    /// When the preferred session is open elsewhere, only unsaved work is
    /// offered instead. An unrelated clean session would be a surprise.
    pub fn resume_for_editor(
        directory: impl AsRef<Path>,
    ) -> anyhow::Result<(Self, SessionSnapshot)> {
        let directory = directory.as_ref();
        let mut open_elsewhere = Vec::new();
        loop {
            let found = Self::load_latest_except(directory, &open_elsewhere);
            if !open_elsewhere.is_empty()
                && !found
                    .as_ref()
                    .is_ok_and(|(_, snapshot)| has_unsaved_work(snapshot))
            {
                anyhow::bail!(
                    "this session is already open in another Red window; close that window before resuming it"
                );
            }
            let store = found?.0.for_editor();
            if store.claim_for_editor(&SnapshotWriteDirectory::open(&store)?)? {
                // The previous owner may have written once more before it let go.
                let snapshot = store.load()?;
                return Ok((store, snapshot));
            }
            open_elsewhere.push(store.directory);
        }
    }

    /// Returns false when another editor owns this store.
    fn claim_for_editor(&self, directory: &SnapshotWriteDirectory) -> io::Result<bool> {
        let Some(claim) = &self.editor_claim else {
            return Ok(true);
        };
        let mut claim = claim.lock().unwrap_or_else(|poison| poison.into_inner());
        if claim.is_none() {
            *claim = WorkspaceLock::try_claim(directory.create(EDITOR_LOCK, Creation::Lock)?)?;
        }
        Ok(claim.is_some())
    }

    /// Notes in the claimed `editor.lock` that this editor has not quit yet. After a crash
    /// the note stays, while the operating system releases the claim.
    fn mark_open(&self) -> io::Result<()> {
        if let Some(claim) = &self.editor_claim {
            let claim = claim.lock().unwrap_or_else(|poison| poison.into_inner());
            if let Some(claim) = &*claim {
                if claim.file().metadata()?.len() == 0 {
                    claim.file().write_all(b"open\n")?;
                }
            }
        }
        Ok(())
    }

    /// Notes that the user has quit, so nobody misses what this session leaves unsaved.
    pub(crate) fn mark_ended(&self) {
        if let Some(claim) = &self.editor_claim {
            let claim = claim.lock().unwrap_or_else(|poison| poison.into_inner());
            if let Some(Err(error)) = claim.as_ref().map(|claim| claim.file().set_len(0)) {
                crate::log!("Could not note the end of the session: {error}");
            }
        }
    }

    /// Whether an editor has this session open, or ended without the user's quit.
    fn is_marked_open(&self) -> bool {
        fs::symlink_metadata(self.directory.join(EDITOR_LOCK))
            .is_ok_and(|lock| lock.is_file() && lock.len() > 0)
    }

    /// Loads the preferred recoverable snapshot from the root and owner stores.
    ///
    /// Recoverable dirty snapshots rank ahead of clean snapshots. Text of an
    /// editor that crashed ranks ahead of what the user left by quitting.
    /// Then capture time and generation break ties.
    pub fn load_latest(directory: impl AsRef<Path>) -> anyhow::Result<SessionSnapshot> {
        Self::load_latest_with_store(directory).map(|(_, snapshot)| snapshot)
    }

    /// Loads the preferred snapshot together with the store that supplied it.
    pub fn load_latest_with_store(
        directory: impl AsRef<Path>,
    ) -> anyhow::Result<(Self, SessionSnapshot)> {
        Self::load_latest_except(directory.as_ref(), &[])
    }

    fn load_latest_except(
        directory: &Path,
        excluded: &[PathBuf],
    ) -> anyhow::Result<(Self, SessionSnapshot)> {
        if let Ok(metadata) = fs::symlink_metadata(directory) {
            anyhow::ensure!(
                !metadata.file_type().is_symlink(),
                "session snapshot root must not be a symlink"
            );
        }
        #[cfg(not(unix))]
        match portable_session_directory(directory, /*create*/ false) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }

        let mut stores = vec![Self::new(directory)];
        match fs::read_dir(directory) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry?;
                    if entry.file_type()?.is_dir() {
                        stores.push(Self {
                            directory: entry.path(),
                            namespace_root: Some(directory.to_path_buf()),
                            editor_claim: None,
                        });
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }

        stores.retain(|store| !excluded.contains(&store.directory));

        let mut latest = None;
        let mut last_error = None;
        for store in stores {
            match store.load() {
                Ok(snapshot) => {
                    let recoverable = has_unsaved_work(&snapshot);
                    let rank = (
                        recoverable,
                        store.is_marked_open() && abandoned::has_text_to_miss(&snapshot),
                        snapshot.saved_at_ms,
                        snapshot.generation,
                    );
                    if latest.as_ref().is_none_or(|(_, _, best)| rank > *best) {
                        latest = Some((store, snapshot, rank));
                    }
                }
                Err(error) => last_error = Some(error),
            }
        }
        latest
            .map(|(store, snapshot, _)| (store, snapshot))
            .ok_or_else(|| {
                last_error
                    .unwrap_or_else(|| anyhow::anyhow!("no recoverable session snapshots found"))
            })
    }

    #[must_use]
    /// Returns the path reserved for the newest complete generation.
    pub fn latest_path(&self) -> PathBuf {
        self.directory.join(LATEST)
    }

    #[cfg(test)]
    fn previous_path(&self) -> PathBuf {
        self.directory.join(PREVIOUS)
    }

    #[cfg(any(unix, windows))]
    fn namespace(&self) -> io::Result<Option<(&Path, &std::ffi::OsStr)>> {
        let Some(root) = self.namespace_root.as_deref() else {
            return Ok(None);
        };
        let relative = self.directory.strip_prefix(root).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "session snapshot directory is outside its namespace root",
            )
        })?;
        let mut components = relative.components();
        match (components.next(), components.next()) {
            (Some(Component::Normal(name)), None) => Ok(Some((root, name))),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "session snapshot namespace contains an invalid directory component",
            )),
        }
    }

    fn temporary_name() -> String {
        let id = NEXT_TEMPORARY_SNAPSHOT_ID.fetch_add(1, Ordering::Relaxed);
        format!("snapshot-{}-{id}.tmp", std::process::id())
    }

    /// Loads and validates this store's newest usable generation.
    ///
    /// A missing or invalid `latest.json` falls back to `previous.json`.
    /// Other I/O errors are surfaced rather than silently bypassed.
    pub fn load(&self) -> anyhow::Result<SessionSnapshot> {
        self.load_optional()?
            .ok_or_else(|| anyhow::anyhow!("no session snapshots found"))
    }

    fn load_optional(&self) -> anyhow::Result<Option<SessionSnapshot>> {
        let selected = generation::select(generation::Access::Recover, |name| {
            open_snapshot(&self.directory.join(name))
        })?;
        Ok(selected.map(|entry| entry.snapshot))
    }

    /// Atomically writes the next snapshot generation.
    ///
    /// The method updates `snapshot.version` and `snapshot.generation`, syncs
    /// the temporary file, rotates the previous generation, and finally syncs
    /// the containing directory.
    pub fn write(&self, snapshot: &mut SessionSnapshot) -> anyhow::Result<()> {
        self.write_with_fault(snapshot, SnapshotFault::None)
    }

    #[doc(hidden)]
    pub fn write_with_fault(
        &self,
        snapshot: &mut SessionSnapshot,
        fault: SnapshotFault,
    ) -> anyhow::Result<()> {
        self.write_with_fault_and_directory_hook(snapshot, fault, || {})
    }

    fn write_with_fault_and_directory_hook(
        &self,
        snapshot: &mut SessionSnapshot,
        fault: SnapshotFault,
        after_directory_open: impl FnOnce(),
    ) -> anyhow::Result<()> {
        let directory = SnapshotWriteDirectory::open(self)?;
        anyhow::ensure!(
            self.claim_for_editor(&directory)?,
            "another Red window owns this recovery session"
        );
        if let Err(error) = self.mark_open() {
            crate::log!("Could not note that the session is open: {error}");
        }
        let claim = directory.create(".snapshot.lock", Creation::Lock)?;
        let _lock = WorkspaceLock::try_claim(claim)?
            .ok_or_else(|| anyhow::anyhow!("session snapshot is being updated, try again"))?;
        after_directory_open();
        let selected =
            generation::select(generation::Access::Rotate, |name| directory.open_file(name))?;
        let (previous, rotate_latest) = selected.map_or((0, false), |entry| {
            (entry.snapshot.generation, entry.is_latest)
        });
        let generation = previous
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("session generation overflow"))?;
        let original = (snapshot.version, snapshot.generation);
        (snapshot.version, snapshot.generation) = (SESSION_SCHEMA_VERSION, generation);
        let encoded = snapshot.encode();
        (snapshot.version, snapshot.generation) = original;
        let encoded = encoded?;
        anyhow::ensure!(
            encoded.len() as u64 <= MAX_SESSION_SNAPSHOT_BYTES,
            "session snapshot exceeds the {MAX_SESSION_SNAPSHOT_BYTES}-byte recovery limit"
        );
        let temporary_name = Self::temporary_name();
        let mut temporary_created = false;
        let result = (|| -> anyhow::Result<()> {
            let mut temporary = directory.create(&temporary_name, Creation::Temporary)?;
            temporary_created = true;
            temporary.write_all(&encoded)?;
            temporary.sync_all()?;
            if fault == SnapshotFault::AfterTempSync {
                anyhow::bail!("injected snapshot failure after temporary-file sync");
            }

            if rotate_latest {
                directory.remove_if_exists(PREVIOUS)?;
                directory.rename(LATEST, PREVIOUS)?;
            } else {
                directory.remove_if_exists(LATEST)?;
            }
            if fault == SnapshotFault::AfterRotate {
                anyhow::bail!("injected snapshot failure after generation rotation");
            }
            directory.rename(&temporary_name, LATEST)?;
            (snapshot.version, snapshot.generation) = (SESSION_SCHEMA_VERSION, generation);
            directory.sync()?;
            Ok(())
        })();
        if result.is_err() && temporary_created {
            let _ = directory.remove_if_exists(&temporary_name);
        }
        result
    }
}

fn has_unsaved_work(snapshot: &SessionSnapshot) -> bool {
    snapshot.buffers.iter().any(|buffer| buffer.dirty)
}

enum Creation {
    Temporary,
    Lock,
}

#[cfg(unix)]
struct SnapshotWriteDirectory {
    directory: File,
}

#[cfg(unix)]
impl SnapshotWriteDirectory {
    fn open(store: &SessionStore) -> io::Result<Self> {
        use std::os::unix::fs::PermissionsExt as _;

        let directory = if let Some((root, name)) = store.namespace()? {
            let directory = open_or_create_session_directory(root)?;
            directory.set_permissions(fs::Permissions::from_mode(0o700))?;
            open_or_create_session_child(&directory, name)?
        } else {
            open_or_create_session_directory(&store.directory)?
        };
        directory.set_permissions(fs::Permissions::from_mode(0o700))?;
        Ok(Self { directory })
    }

    fn open_file(&self, name: &str) -> io::Result<File> {
        use nix::errno::Errno;
        open_at(Some(&self.directory), name.as_ref(), Open::Read).map_err(|error| match error {
            Errno::ELOOP | Errno::ENOTDIR => io::Error::new(
                io::ErrorKind::InvalidData,
                "session snapshot must be a regular file and cannot be a symlink",
            ),
            other => other.into(),
        })
    }

    fn create(&self, name: &str, creation: Creation) -> io::Result<File> {
        let how = match creation {
            Creation::Temporary => Open::CreateNew(0o600),
            Creation::Lock => Open::Claim,
        };
        Ok(open_at(Some(&self.directory), name.as_ref(), how)?)
    }

    fn remove_if_exists(&self, name: &str) -> io::Result<()> {
        use std::os::fd::AsRawFd as _;

        use nix::{
            errno::Errno,
            unistd::{unlinkat, UnlinkatFlags},
        };

        match unlinkat(
            Some(self.directory.as_raw_fd()),
            name,
            UnlinkatFlags::NoRemoveDir,
        ) {
            Ok(()) | Err(Errno::ENOENT) => Ok(()),
            Err(error) => Err(io::Error::from_raw_os_error(error as i32)),
        }
    }

    fn rename(&self, source: &str, destination: &str) -> io::Result<()> {
        use std::os::fd::AsRawFd as _;

        use nix::fcntl::renameat;

        renameat(
            Some(self.directory.as_raw_fd()),
            source,
            Some(self.directory.as_raw_fd()),
            destination,
        )
        .map_err(|error| io::Error::from_raw_os_error(error as i32))
    }

    fn sync(&self) -> io::Result<()> {
        self.directory.sync_all()
    }
}

#[cfg(windows)]
struct SnapshotWriteDirectory {
    directories: Vec<File>,
}

#[cfg(windows)]
impl SnapshotWriteDirectory {
    fn open(store: &SessionStore) -> io::Result<Self> {
        let directories = if let Some((root, name)) = store.namespace()? {
            let mut directories = open_windows_session_directories(
                root, /*create*/ true, /*write_dac*/ true,
            )?;
            protect_windows_session_handle(
                directories
                    .last()
                    .ok_or_else(empty_session_directory_stack)?,
                /*inherit*/ true,
            )?;
            let parent = directories
                .last()
                .ok_or_else(empty_session_directory_stack)?;
            directories.push(open_windows_session_directory_child(
                parent, name, /*create*/ true, /*write_dac*/ true,
            )?);
            directories
        } else {
            open_windows_session_directories(
                &store.directory,
                /*create*/ true,
                /*write_dac*/ true,
            )?
        };
        protect_windows_session_handle(
            directories
                .last()
                .ok_or_else(empty_session_directory_stack)?,
            /*inherit*/ true,
        )?;
        Ok(Self { directories })
    }

    fn directory(&self) -> io::Result<&File> {
        self.directories
            .last()
            .ok_or_else(empty_session_directory_stack)
    }

    fn open_file(&self, name: &str) -> io::Result<File> {
        use windows_sys::{
            Wdk::Storage::FileSystem::FILE_OPEN, Win32::Storage::FileSystem::FILE_GENERIC_READ,
        };

        let file = open_windows_session_child(
            self.directory()?,
            name.as_ref(),
            FILE_GENERIC_READ,
            FILE_OPEN,
            Some(/*directory*/ false),
            /*share_delete*/ true,
        )?;
        Ok(file)
    }

    fn create(&self, name: &str, creation: Creation) -> io::Result<File> {
        use windows_sys::{
            Wdk::Storage::FileSystem::{FILE_CREATE, FILE_OPEN_IF},
            Win32::Storage::FileSystem::{FILE_GENERIC_WRITE, WRITE_DAC},
        };

        let file = open_windows_session_child(
            self.directory()?,
            name.as_ref(),
            match creation {
                Creation::Temporary => FILE_GENERIC_WRITE | WRITE_DAC,
                Creation::Lock => FILE_GENERIC_WRITE,
            },
            match creation {
                Creation::Temporary => FILE_CREATE,
                Creation::Lock => FILE_OPEN_IF,
            },
            Some(/*directory*/ false),
            matches!(creation, Creation::Temporary),
        )?;
        if matches!(creation, Creation::Temporary) {
            protect_windows_session_handle(&file, /*inherit*/ false)?;
        }
        Ok(file)
    }

    fn remove_if_exists(&self, name: &str) -> io::Result<()> {
        use std::{mem, os::windows::io::AsRawHandle as _};

        use windows_sys::{
            Wdk::Storage::FileSystem::FILE_OPEN,
            Win32::{
                Foundation::ERROR_ACCESS_DENIED,
                Storage::FileSystem::{
                    FileDispositionInfo, FileDispositionInfoEx, SetFileInformationByHandle, DELETE,
                    FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
                    FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO,
                    FILE_DISPOSITION_INFO_EX, FILE_READ_ATTRIBUTES,
                },
            },
        };

        let file = match open_windows_session_child(
            self.directory()?,
            name.as_ref(),
            DELETE | FILE_READ_ATTRIBUTES,
            FILE_OPEN,
            None,
            /*share_delete*/ true,
        ) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        validate_windows_session_handle(
            &file,
            Some(/*directory*/ false),
            /*allow_reparse*/ true,
            name,
        )?;
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: `file` is an open no-follow child of the retained session directory,
        // and `disposition` remains valid for the duration of the call.
        let result = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle().cast(),
                FileDispositionInfo,
                (&disposition as *const FILE_DISPOSITION_INFO).cast(),
                mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
        if result != 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_ACCESS_DENIED as i32) {
            return Err(error);
        }
        let disposition = FILE_DISPOSITION_INFO_EX {
            Flags: FILE_DISPOSITION_FLAG_DELETE
                | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS
                | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
        };
        // SAFETY: `file` is an open no-follow child of the retained session directory,
        // and `disposition` remains valid for the duration of the call.
        let result = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle().cast(),
                FileDispositionInfoEx,
                (&disposition as *const FILE_DISPOSITION_INFO_EX).cast(),
                mem::size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
            )
        };
        if result == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn rename(&self, source: &str, destination: &str) -> io::Result<()> {
        use std::{mem, os::windows::ffi::OsStrExt as _, os::windows::io::AsRawHandle as _};

        use windows_sys::{
            Wdk::Storage::FileSystem::{
                FileRenameInformation, FileRenameInformationEx, NtSetInformationFile, FILE_OPEN,
                FILE_RENAME_IGNORE_READONLY_ATTRIBUTE, FILE_RENAME_INFORMATION,
                FILE_RENAME_INFORMATION_0, FILE_RENAME_POSIX_SEMANTICS,
                FILE_RENAME_REPLACE_IF_EXISTS,
            },
            Win32::{
                Foundation::{RtlNtStatusToDosError, STATUS_ACCESS_DENIED, STATUS_SUCCESS},
                Storage::FileSystem::{DELETE, FILE_READ_ATTRIBUTES},
                System::IO::IO_STATUS_BLOCK,
            },
        };

        let file = open_windows_session_child(
            self.directory()?,
            source.as_ref(),
            DELETE | FILE_READ_ATTRIBUTES,
            FILE_OPEN,
            Some(/*directory*/ false),
            /*share_delete*/ true,
        )?;
        let destination = std::ffi::OsStr::new(destination)
            .encode_wide()
            .collect::<Vec<_>>();
        let destination_bytes = destination
            .len()
            .checked_mul(mem::size_of::<u16>())
            .and_then(|length| u32::try_from(length).ok())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "session snapshot destination is too long",
                )
            })?;
        let byte_len = mem::size_of::<FILE_RENAME_INFORMATION>()
            .checked_add(destination_bytes as usize)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "session snapshot destination is too long",
                )
            })?;
        let words = byte_len.div_ceil(mem::size_of::<usize>());
        let mut storage = vec![0usize; words];
        let rename = storage.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
        // SAFETY: `storage` is suitably aligned and large enough for the fixed header
        // plus the complete UTF-16 destination. The destination handle is retained.
        unsafe {
            std::ptr::write(
                rename,
                FILE_RENAME_INFORMATION {
                    Anonymous: FILE_RENAME_INFORMATION_0 {
                        ReplaceIfExists: true,
                    },
                    RootDirectory: self.directory()?.as_raw_handle().cast(),
                    FileNameLength: destination_bytes,
                    FileName: [0],
                },
            );
            std::ptr::copy_nonoverlapping(
                destination.as_ptr(),
                std::ptr::addr_of_mut!((*rename).FileName).cast::<u16>(),
                destination.len(),
            );
        }
        let buffer_len = u32::try_from(storage.len() * mem::size_of::<usize>()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "session snapshot destination is too long",
            )
        })?;
        let mut status_block = IO_STATUS_BLOCK::default();
        // SAFETY: `file` and the destination directory are pinned no-follow handles;
        // `storage` contains a valid variable-sized `FILE_RENAME_INFORMATION` for this call.
        let status = unsafe {
            NtSetInformationFile(
                file.as_raw_handle().cast(),
                &mut status_block,
                rename.cast(),
                buffer_len,
                FileRenameInformation,
            )
        };
        if status == STATUS_SUCCESS {
            return Ok(());
        }
        if status != STATUS_ACCESS_DENIED {
            return Err(io::Error::from_raw_os_error(unsafe {
                RtlNtStatusToDosError(status) as i32
            }));
        }
        // SAFETY: `rename` still points to the aligned, initialized rename buffer.
        unsafe {
            (*rename).Anonymous = FILE_RENAME_INFORMATION_0 {
                Flags: FILE_RENAME_REPLACE_IF_EXISTS
                    | FILE_RENAME_POSIX_SEMANTICS
                    | FILE_RENAME_IGNORE_READONLY_ATTRIBUTE,
            };
        }
        // SAFETY: `file` and the destination directory are pinned no-follow handles;
        // `storage` contains a valid variable-sized `FILE_RENAME_INFORMATION` for this call.
        let status = unsafe {
            NtSetInformationFile(
                file.as_raw_handle().cast(),
                &mut status_block,
                rename.cast(),
                buffer_len,
                FileRenameInformationEx,
            )
        };
        if status != STATUS_SUCCESS {
            return Err(io::Error::from_raw_os_error(unsafe {
                RtlNtStatusToDosError(status) as i32
            }));
        }
        Ok(())
    }

    fn sync(&self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(windows)]
fn empty_session_directory_stack() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "session snapshot directory stack is empty",
    )
}

#[cfg(windows)]
fn open_windows_session_directories(
    path: &Path,
    create: bool,
    write_dac: bool,
) -> io::Result<Vec<File>> {
    use std::os::windows::fs::OpenOptionsExt as _;

    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
    };

    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut root = PathBuf::new();
    let mut components = Vec::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => root.push(prefix.as_os_str()),
            Component::RootDir => root.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => components.push(None),
            Component::Normal(name) => components.push(Some(name.to_owned())),
        }
    }
    if root.as_os_str().is_empty() || components.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "session snapshot directory must be below a volume root",
        ));
    }
    let root_handle = OpenOptions::new()
        .access_mode(FILE_TRAVERSE | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&root)?;
    validate_windows_session_handle(
        &root_handle,
        Some(/*directory*/ true),
        /*allow_reparse*/ false,
        &root.display(),
    )?;
    let mut directories = vec![root_handle];
    let mut stack = vec![0usize];
    let mut final_components = Vec::new();
    for (index, component) in components.iter().enumerate() {
        if component.is_some() {
            final_components.push(index);
        } else if final_components.pop().is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "session snapshot directory cannot traverse above its volume root",
            ));
        }
    }
    let final_component = final_components.last().copied().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "session snapshot directory must be below a volume root",
        )
    })?;
    for (index, component) in components.into_iter().enumerate() {
        let Some(name) = component else {
            stack.pop();
            continue;
        };
        let parent_index = *stack.last().ok_or_else(empty_session_directory_stack)?;
        let parent = directories
            .get(parent_index)
            .ok_or_else(empty_session_directory_stack)?;
        directories.push(open_windows_session_directory_child(
            parent,
            &name,
            create,
            /*write_dac*/ write_dac && index == final_component,
        )?);
        stack.push(directories.len() - 1);
    }
    let final_index = *stack.last().ok_or_else(empty_session_directory_stack)?;
    if final_index == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "session snapshot directory must be below a volume root",
        ));
    }
    if final_index + 1 != directories.len() {
        directories.push(
            directories
                .get(final_index)
                .ok_or_else(empty_session_directory_stack)?
                .try_clone()?,
        );
    }
    Ok(directories)
}

#[cfg(windows)]
fn portable_session_directory(path: &Path, create: bool) -> io::Result<()> {
    open_windows_session_directories(path, create, /*write_dac*/ false).map(|_| ())
}

#[cfg(windows)]
fn open_windows_session_directory_child(
    directory: &File,
    name: &std::ffi::OsStr,
    create: bool,
    write_dac: bool,
) -> io::Result<File> {
    use windows_sys::{
        Wdk::Storage::FileSystem::{FILE_OPEN, FILE_OPEN_IF},
        Win32::Storage::FileSystem::{FILE_READ_ATTRIBUTES, FILE_TRAVERSE, WRITE_DAC},
    };

    open_windows_session_child(
        directory,
        name,
        FILE_TRAVERSE | FILE_READ_ATTRIBUTES | if write_dac { WRITE_DAC } else { 0 },
        if create { FILE_OPEN_IF } else { FILE_OPEN },
        Some(/*directory*/ true),
        /*share_delete*/ false,
    )
}

#[cfg(windows)]
fn open_windows_session_child(
    directory: &File,
    name: &std::ffi::OsStr,
    desired_access: u32,
    disposition: u32,
    is_directory: Option<bool>,
    share_delete: bool,
) -> io::Result<File> {
    use std::{mem, os::windows::ffi::OsStrExt as _, os::windows::io::AsRawHandle as _};

    use windows_sys::{
        Wdk::{
            Foundation::OBJECT_ATTRIBUTES,
            Storage::FileSystem::{
                NtCreateFile, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE,
                FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT,
            },
        },
        Win32::{
            Foundation::{
                RtlNtStatusToDosError, OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE,
                STATUS_FILE_IS_A_DIRECTORY, STATUS_IO_REPARSE_TAG_NOT_HANDLED,
                STATUS_NOT_A_DIRECTORY, STATUS_REPARSE_POINT_ENCOUNTERED,
                STATUS_STOPPED_ON_SYMLINK, STATUS_SUCCESS, UNICODE_STRING,
            },
            Storage::FileSystem::{
                FILE_ATTRIBUTE_NORMAL, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
                FILE_SHARE_WRITE, SYNCHRONIZE,
            },
            System::IO::IO_STATUS_BLOCK,
        },
    };

    let name = name.encode_wide().collect::<Vec<_>>();
    if name.is_empty()
        || name.contains(&0)
        || name
            .iter()
            .any(|character| *character == b'/' as u16 || *character == b'\\' as u16)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "session snapshot child must be a single non-empty path component",
        ));
    }
    let byte_len = u16::try_from(name.len() * mem::size_of::<u16>()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "session snapshot child name is too long",
        )
    })?;
    let unicode_name = UNICODE_STRING {
        Length: byte_len,
        MaximumLength: byte_len,
        Buffer: name.as_ptr().cast_mut(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: directory.as_raw_handle().cast(),
        ObjectName: &unicode_name,
        Attributes: OBJ_CASE_INSENSITIVE
            | if is_directory.is_none() {
                0
            } else {
                OBJ_DONT_REPARSE
            },
        SecurityDescriptor: std::ptr::null(),
        SecurityQualityOfService: std::ptr::null(),
    };
    let mut status_block = IO_STATUS_BLOCK::default();
    let mut handle = std::ptr::null_mut();
    let mut options = FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;
    options |= match is_directory {
        Some(true) => FILE_DIRECTORY_FILE,
        Some(false) => FILE_NON_DIRECTORY_FILE,
        None => 0,
    };
    let share =
        FILE_SHARE_READ | FILE_SHARE_WRITE | if share_delete { FILE_SHARE_DELETE } else { 0 };
    // SAFETY: every pointer refers to valid storage for the duration of this synchronous
    // call; the child is resolved relative to the retained parent without reparsing.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            desired_access | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            &attributes,
            &mut status_block,
            std::ptr::null(),
            FILE_ATTRIBUTE_NORMAL,
            share,
            disposition,
            options,
            std::ptr::null(),
            0,
        )
    };
    if status != STATUS_SUCCESS {
        if matches!(
            status,
            STATUS_FILE_IS_A_DIRECTORY
                | STATUS_NOT_A_DIRECTORY
                | STATUS_IO_REPARSE_TAG_NOT_HANDLED
                | STATUS_REPARSE_POINT_ENCOUNTERED
                | STATUS_STOPPED_ON_SYMLINK
        ) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "session snapshot path must be regular and cannot contain a non-directory component or directory reparse point",
            ));
        }
        // SAFETY: `status` is the NTSTATUS returned by `NtCreateFile`.
        let error = unsafe { RtlNtStatusToDosError(status) };
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    use std::os::windows::io::FromRawHandle as _;
    // SAFETY: a successful `NtCreateFile` returned a new owned handle.
    let file = unsafe { File::from_raw_handle(handle.cast()) };
    validate_windows_session_handle(
        &file,
        is_directory,
        /*allow_reparse*/ is_directory.is_none(),
        "session snapshot child",
    )?;
    Ok(file)
}

#[cfg(windows)]
fn validate_windows_session_handle(
    file: &File,
    is_directory: Option<bool>,
    allow_reparse: bool,
    description: &(impl std::fmt::Display + ?Sized),
) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt as _;

    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;

    let metadata = file.metadata()?;
    let reparse = portable_session_reparse_point(&metadata);
    let directory = metadata.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0;
    let unexpected_reparse = reparse && !allow_reparse;
    let unexpected_directory_kind = is_directory.is_some_and(|expected| directory != expected);
    let unexpected_non_file =
        !reparse && is_directory == Some(false) && !metadata.file_type().is_file();
    if unexpected_reparse || unexpected_directory_kind || unexpected_non_file {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "session snapshot entry cannot be a directory reparse point or an unexpected file type: {description}"
            ),
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn protect_windows_session_handle(file: &File, inherit: bool) -> io::Result<()> {
    let current_user = windows_current_user_sid_string()?;
    let sddl = if inherit {
        format!("D:P(A;OICI;FA;;;{current_user})")
    } else {
        format!("D:P(A;;FA;;;{current_user})")
    };
    set_windows_session_dacl(file, &sddl)
}

#[cfg(windows)]
fn windows_current_user_sid_string() -> io::Result<String> {
    use std::{
        mem,
        os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle},
    };

    use windows_sys::Win32::{
        Foundation::ERROR_INSUFFICIENT_BUFFER,
        Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER},
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };

    let mut raw_token = std::ptr::null_mut();
    // SAFETY: `raw_token` receives a new owned token handle for the current process.
    let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) };
    if opened == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `OpenProcessToken` returned a new owned handle and `token` becomes its
    // sole owner.
    let token = unsafe { OwnedHandle::from_raw_handle(raw_token.cast()) };

    let mut byte_len = 0;
    // SAFETY: a zero-sized query with a null buffer reports the required size.
    let queried = unsafe {
        GetTokenInformation(
            token.as_raw_handle().cast(),
            TokenUser,
            std::ptr::null_mut(),
            0,
            &mut byte_len,
        )
    };
    let query_error = io::Error::last_os_error();
    if queried != 0
        || query_error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32)
        || byte_len < mem::size_of::<TOKEN_USER>() as u32
    {
        return if queried == 0
            && query_error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32)
        {
            Err(query_error)
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "current process token returned an invalid user SID size",
            ))
        };
    }

    let byte_len = byte_len as usize;
    let mut storage = vec![0usize; byte_len.div_ceil(mem::size_of::<usize>())];
    let mut returned_len = 0;
    // SAFETY: `storage` is aligned and large enough for the requested `TOKEN_USER`;
    // the token handle remains valid for the duration of the synchronous call.
    let queried = unsafe {
        GetTokenInformation(
            token.as_raw_handle().cast(),
            TokenUser,
            storage.as_mut_ptr().cast(),
            byte_len as u32,
            &mut returned_len,
        )
    };
    if queried == 0 {
        return Err(io::Error::last_os_error());
    }
    if returned_len < mem::size_of::<TOKEN_USER>() as u32 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "current process token returned an incomplete user SID",
        ));
    }
    // SAFETY: the successful query initialized a `TOKEN_USER` at the start of the
    // suitably aligned storage, and its SID remains valid while `storage` is alive.
    let user = unsafe { &*storage.as_ptr().cast::<TOKEN_USER>() };
    // SAFETY: `user.User.Sid` points into the live `GetTokenInformation` buffer.
    unsafe { windows_sid_string(user.User.Sid) }
}

#[cfg(windows)]
/// Convert a Windows SID to its stable numeric string form.
///
/// # Safety
///
/// `sid` must remain readable and point to a valid SID for the duration of this call.
unsafe fn windows_sid_string(sid: windows_sys::Win32::Security::PSID) -> io::Result<String> {
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{Authorization::ConvertSidToStringSidW, IsValidSid},
    };

    // SAFETY: the caller guarantees that a non-null `sid` remains readable here.
    if sid.is_null() || unsafe { IsValidSid(sid) } == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "current process token has an invalid user SID",
        ));
    }
    let mut encoded = std::ptr::null_mut();
    // SAFETY: `sid` is valid and `encoded` receives system-allocated UTF-16 storage.
    let converted = unsafe { ConvertSidToStringSidW(sid, &mut encoded) };
    if converted == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful conversion returns a NUL-terminated UTF-16 SID string.
    let result = unsafe {
        let mut length = 0;
        while *encoded.add(length) != 0 {
            length += 1;
        }
        String::from_utf16(std::slice::from_raw_parts(encoded, length))
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    };
    // SAFETY: `encoded` was allocated by `ConvertSidToStringSidW`.
    unsafe { LocalFree(encoded.cast()) };
    result
}

#[cfg(windows)]
fn set_windows_session_dacl(file: &File, sddl: &str) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle as _;

    use windows_sys::Wdk::Storage::FileSystem::NtSetSecurityObject;
    use windows_sys::Win32::{
        Foundation::{LocalFree, RtlNtStatusToDosError, STATUS_SUCCESS},
        Security::{
            Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetSecurityDescriptorDacl, DACL_SECURITY_INFORMATION,
            PROTECTED_DACL_SECURITY_INFORMATION,
        },
    };

    let mut sddl = sddl.encode_utf16().collect::<Vec<_>>();
    sddl.push(0);
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: `sddl` is NUL-terminated UTF-16 and `descriptor` receives the owned
    // security descriptor allocated by the system.
    let converted = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    };
    if converted == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut dacl_present = 0;
    let mut dacl_defaulted = 0;
    let mut dacl = std::ptr::null_mut();
    // SAFETY: `descriptor` is a valid descriptor returned by the conversion above.
    let extracted = unsafe {
        GetSecurityDescriptorDacl(
            descriptor,
            &mut dacl_present,
            &mut dacl,
            &mut dacl_defaulted,
        )
    };
    let result = if extracted == 0 || dacl_present == 0 || dacl.is_null() {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "session snapshot user-only security descriptor has no DACL",
        ))
    } else {
        // SAFETY: the target is the retained session handle with `WRITE_DAC`, and the
        // self-relative descriptor remains valid until it is released below. Unlike
        // `SetSecurityInfo`, this updates only the pinned object and does not attempt
        // to propagate inheritable ACEs through unrelated descendants.
        let status = unsafe {
            NtSetSecurityObject(
                file.as_raw_handle().cast(),
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                descriptor,
            )
        };
        if status == STATUS_SUCCESS {
            Ok(())
        } else {
            // SAFETY: `status` is the NTSTATUS returned by `NtSetSecurityObject`.
            let error = unsafe { RtlNtStatusToDosError(status) };
            Err(io::Error::from_raw_os_error(error as i32))
        }
    };
    // SAFETY: `descriptor` was allocated by `ConvertStringSecurityDescriptor...`.
    unsafe { LocalFree(descriptor.cast()) };
    result
}

#[cfg(all(not(unix), not(windows)))]
struct SnapshotWriteDirectory {
    directory: PathBuf,
}

#[cfg(all(not(unix), not(windows)))]
impl SnapshotWriteDirectory {
    fn open(store: &SessionStore) -> io::Result<Self> {
        if let Some(root) = store.namespace_root.as_deref() {
            portable_session_directory(root, /*create*/ true)?;
        }
        portable_session_directory(&store.directory, /*create*/ true)?;
        Ok(Self {
            directory: store.directory.clone(),
        })
    }

    fn open_file(&self, name: &str) -> io::Result<File> {
        open_snapshot(&self.directory.join(name))
    }

    fn create(&self, name: &str, creation: Creation) -> io::Result<File> {
        portable_session_directory(&self.directory, /*create*/ false)?;
        let path = self.directory.join(name);
        match creation {
            Creation::Temporary => OpenOptions::new().write(true).create_new(true).open(path),
            Creation::Lock => crate::private_storage::WorkspaceLock::open(&path),
        }
    }

    fn remove_if_exists(&self, name: &str) -> io::Result<()> {
        portable_session_directory(&self.directory, /*create*/ false)?;
        let path = self.directory.join(name);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_dir() => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "session snapshot file cannot be a directory or directory reparse point: {}",
                    path.display()
                ),
            )),
            Ok(metadata)
                if metadata.file_type().is_file()
                    || metadata.file_type().is_symlink()
                    || portable_session_reparse_point(&metadata) =>
            {
                fs::remove_file(path)
            }
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "session snapshot file must be regular or an unlinkable file reparse point: {}",
                    path.display()
                ),
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn rename(&self, source: &str, destination: &str) -> io::Result<()> {
        portable_session_directory(&self.directory, /*create*/ false)?;
        let source = self.directory.join(source);
        let destination = self.directory.join(destination);
        portable_session_file_metadata(&source)?;
        match portable_session_file_metadata(&destination) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        fs::rename(source, destination)
    }

    fn sync(&self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(all(not(unix), not(windows)))]
fn portable_session_directory(path: &Path, create: bool) -> io::Result<()> {
    use std::path::Component;

    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut current = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => current.push(prefix.as_os_str()),
            Component::RootDir => current.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                current.pop();
            }
            Component::Normal(name) => {
                current.push(name);
                let metadata = match fs::symlink_metadata(&current) {
                    Ok(metadata) => metadata,
                    Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
                        match fs::create_dir(&current) {
                            Ok(()) => {}
                            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                            Err(error) => return Err(error),
                        }
                        fs::symlink_metadata(&current)?
                    }
                    Err(error) => return Err(error),
                };
                if metadata.file_type().is_symlink()
                    || portable_session_reparse_point(&metadata)
                    || !metadata.file_type().is_dir()
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "session snapshot directory cannot contain a symlink, reparse point, or non-directory component: {}",
                            current.display()
                        ),
                    ));
                }
            }
        }
    }
    Ok(())
}

#[cfg(all(not(unix), not(windows)))]
fn portable_session_file_metadata(path: &Path) -> io::Result<fs::Metadata> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "session snapshot file must be below a directory",
        )
    })?;
    portable_session_directory(parent, /*create*/ false)?;
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink()
        || portable_session_reparse_point(&metadata)
        || !metadata.file_type().is_file()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "session snapshot file must be regular and cannot be a symlink or reparse point: {}",
                path.display()
            ),
        ));
    }
    Ok(metadata)
}

#[cfg(windows)]
use crate::private_storage::is_reparse_point as portable_session_reparse_point;

#[cfg(all(not(unix), not(windows)))]
fn portable_session_reparse_point(_metadata: &fs::Metadata) -> bool {
    false
}

#[cfg(unix)]
fn open_or_create_session_directory(path: &Path) -> io::Result<File> {
    open_or_create_session_directory_with_component_hook(path, |_, _| {})
}

#[cfg(unix)]
fn open_or_create_session_directory_with_component_hook(
    path: &Path,
    before_component: impl FnMut(bool, usize),
) -> io::Result<File> {
    walk_session_path(path, Walk::CreateDirectory, before_component)?
        .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
}

#[cfg(unix)]
fn open_or_create_session_child(parent: &File, name: &std::ffi::OsStr) -> io::Result<File> {
    use nix::errno::Errno;
    open_or_create_child(parent,name,0o700,||Ok::<_,Errno>(()))
        .map(|(file,_)|file)
        .map_err(|error|match error {
            Errno::ELOOP|Errno::ENOTDIR=>io::Error::new(io::ErrorKind::InvalidData,"session snapshot directory must not be a symlink or contain a non-directory component"),
            other=>other.into(),
        })
}

/// Compares every file-backed snapshot buffer with its current disk contents.
///
/// Unreadable files are reported as divergences instead of being treated as
/// empty or unchanged. The returned diffs are diagnostic; this function does
/// not modify either disk or recovered buffer state.
pub fn detect_disk_divergence(snapshot: &SessionSnapshot) -> Vec<RecoveryDivergence> {
    snapshot
        .buffers
        .iter()
        .filter_map(|buffer| {
            let path = buffer.path.as_deref()?;
            let expected = buffer.disk_contents.as_deref();
            let actual_result = read_current_session_disk_contents(Path::new(path));
            let unreadable = actual_result.is_err();
            let actual = actual_result.ok().flatten();
            (unreadable || actual.as_deref() != expected).then(|| RecoveryDivergence {
                path: path.to_string(),
                diff: similar::TextDiff::from_lines(
                    expected.unwrap_or_default(),
                    if unreadable {
                        "[current disk could not be read safely]\n"
                    } else {
                        actual.as_deref().unwrap_or_default()
                    },
                )
                .unified_diff()
                .header("snapshot disk base", "current disk")
                .to_string(),
            })
        })
        .collect()
}

#[cfg(any(unix, windows))]
pub(crate) fn capture_session_disk_fingerprint(
    path: &Path,
) -> io::Result<Option<SessionDiskFingerprint>> {
    let Some(file) = open_session_disk_file(path)? else {
        return Ok(None);
    };
    file_fingerprint(&file).map(Some)
}

#[cfg(all(not(unix), not(windows)))]
pub(crate) fn capture_session_disk_fingerprint(
    path: &Path,
) -> io::Result<Option<SessionDiskFingerprint>> {
    match portable_session_file_metadata(path) {
        Ok(metadata) => session_disk_fingerprint(&metadata).map(Some),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(crate) fn read_session_disk_contents(
    path: &Path,
    expected: SessionDiskFingerprint,
) -> io::Result<String> {
    let file = open_session_disk_file(path)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "session disk base was removed before snapshot read",
        )
    })?;
    let before = file_fingerprint(&file)?;
    if before != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "session disk base changed before snapshot read",
        ));
    }

    let contents =
        crate::file_io::read_bounded_text(&file, expected.len, MAX_SESSION_DISK_CONTENT_BYTES)?
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "session disk base exceeds the snapshot read limit",
                )
            })?;
    let after = file_fingerprint(&file)?;
    let at_path = capture_session_disk_fingerprint(path)?;
    if contents.len() as u64 != expected.len || after != expected || at_path != Some(expected) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "session disk base changed during snapshot read",
        ));
    }
    Ok(contents)
}

#[cfg(all(not(unix), not(windows)))]
fn open_session_disk_file(path: &Path) -> io::Result<Option<File>> {
    portable_session_file_metadata(path)?;
    File::open(path).map(Some)
}

#[cfg(windows)]
fn open_session_disk_file(path: &Path) -> io::Result<Option<File>> {
    use windows_sys::{
        Wdk::Storage::FileSystem::FILE_OPEN, Win32::Storage::FileSystem::FILE_GENERIC_READ,
    };

    let parent = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "session disk base must be below a directory",
        )
    })?;
    let name = path.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "session disk base must name a regular file",
        )
    })?;
    let directories = match open_windows_session_directories(
        parent, /*create*/ false, /*write_dac*/ false,
    ) {
        Ok(directories) => directories,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let directory = directories
        .last()
        .ok_or_else(empty_session_directory_stack)?;
    match open_windows_session_child(
        directory,
        name,
        FILE_GENERIC_READ,
        FILE_OPEN,
        Some(/*directory*/ false),
        /*share_delete*/ true,
    ) {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
fn open_session_disk_file(path: &Path) -> io::Result<Option<File>> {
    open_session_disk_file_with_component_hook(path, |_, _| {})
}

#[cfg(unix)]
fn open_session_disk_file_with_component_hook(
    path: &Path,
    before_component: impl FnMut(bool, usize),
) -> io::Result<Option<File>> {
    walk_session_path(path, Walk::ReadFile, before_component)
}

#[cfg(unix)]
enum Walk {
    CreateDirectory,
    ReadFile,
}

#[cfg(unix)]
fn walk_session_path(
    path: &Path,
    intent: Walk,
    mut before_component: impl FnMut(bool, usize),
) -> io::Result<Option<File>> {
    use nix::errno::Errno;
    let path = normalized_session_disk_path(path)?;
    let components = path
        .components()
        .filter(|component| !matches!(component, Component::RootDir | Component::CurDir))
        .collect::<Vec<_>>();
    if components.is_empty() && matches!(intent, Walk::ReadFile) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "session disk base must be a regular file below the filesystem root",
        ));
    }
    let mut depth = 0usize;
    let component_depths = components
        .iter()
        .map(|component| {
            match component {
                Component::Normal(_) => depth = depth.saturating_add(1),
                Component::ParentDir => depth = depth.saturating_sub(1),
                Component::RootDir | Component::CurDir | Component::Prefix(_) => unreachable!(),
            }
            depth
        })
        .collect::<Vec<_>>();
    let mut future_minimum_depths = vec![depth; components.len() + 1];
    for index in (0..components.len()).rev() {
        future_minimum_depths[index] =
            future_minimum_depths[index + 1].min(component_depths[index]);
    }
    let mut directories = vec![File::open("/")?];
    // Pin each ancestor that a later parent component will revisit.
    for (index, component) in components.iter().enumerate() {
        let leaf_file = index + 1 == components.len() && matches!(intent, Walk::ReadFile);
        match component {
            Component::ParentDir => {
                if leaf_file {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "session disk base must be a regular file",
                    ));
                }
                before_component(true, directories.len());
                if directories.len() > 1 {
                    directories.pop();
                }
            }
            Component::Normal(name) => {
                before_component(false, directories.len());
                let parent = directories.last().expect("pinned root or child");
                let child = match intent {
                    Walk::CreateDirectory => open_or_create_session_child(parent, name)?,
                    Walk::ReadFile => {
                        let how = if leaf_file {
                            Open::Read
                        } else {
                            Open::Directory
                        };
                        match open_at(Some(parent), name, how) {
                            Ok(child) => child,
                            Err(Errno::ENOENT) => return Ok(None),
                            Err(error) => return Err(error.into()),
                        }
                    }
                };
                directories.push(child);
            }
            _ => unreachable!("normalized session path"),
        }
        retain_required_session_directories(
            &mut directories,
            component_depths[index],
            future_minimum_depths[index + 1],
        );
    }
    Ok(directories.pop())
}

#[cfg(unix)]
fn retain_required_session_directories(
    directories: &mut Vec<File>,
    current_depth: usize,
    future_minimum_depth: usize,
) {
    let keep = current_depth
        .saturating_sub(future_minimum_depth.min(current_depth))
        .saturating_add(1);
    let discard = directories.len().saturating_sub(keep);
    directories.drain(..discard);
}

#[cfg(unix)]
fn normalized_session_disk_path(path: &Path) -> io::Result<PathBuf> {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    #[cfg(target_os = "macos")]
    let path = crate::workspace_access::physical_workspace_root(&path);
    if path
        .components()
        .any(|component| matches!(component, Component::Prefix(_)))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "session disk base contains an unsupported path prefix",
        ));
    }
    Ok(path)
}

pub(crate) fn read_current_session_disk_contents(path: &Path) -> io::Result<Option<String>> {
    let Some(fingerprint) = capture_session_disk_fingerprint(path)? else {
        return Ok(None);
    };
    read_session_disk_contents(path, fingerprint).map(Some)
}

#[cfg(not(windows))]
fn file_fingerprint(file: &File) -> io::Result<SessionDiskFingerprint> {
    session_disk_fingerprint(&file.metadata()?)
}

#[cfg(not(windows))]
fn session_disk_fingerprint(metadata: &fs::Metadata) -> io::Result<SessionDiskFingerprint> {
    if !metadata.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "session disk base is not a regular file",
        ));
    }
    if metadata.len() > MAX_SESSION_DISK_CONTENT_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "session disk base exceeds the snapshot read limit",
        ));
    }
    #[cfg(unix)]
    {
        Ok(SessionDiskFingerprint::from_metadata(metadata))
    }
    #[cfg(all(not(unix), not(windows)))]
    {
        Ok(SessionDiskFingerprint {
            len: metadata.len(),
            modified: metadata.modified().ok(),
        })
    }
}

#[cfg(windows)]
fn file_fingerprint(file: &File) -> io::Result<SessionDiskFingerprint> {
    use std::{mem, os::windows::io::AsRawHandle as _};

    use windows_sys::Win32::Storage::FileSystem::{
        FileBasicInfo, FileIdInfo, GetFileInformationByHandleEx, FILE_BASIC_INFO, FILE_ID_INFO,
    };

    let metadata = file.metadata()?;
    if !metadata.file_type().is_file() || portable_session_reparse_point(&metadata) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "session disk base is not a regular file",
        ));
    }
    if metadata.len() > MAX_SESSION_DISK_CONTENT_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "session disk base exceeds the snapshot read limit",
        ));
    }
    let mut identity = FILE_ID_INFO::default();
    // SAFETY: `file` is a valid open handle and `identity` provides a correctly sized
    // output buffer for the requested information class.
    let identified = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle().cast(),
            FileIdInfo,
            (&mut identity as *mut FILE_ID_INFO).cast(),
            mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if identified == 0 {
        return Err(io::Error::last_os_error());
    }
    if identity.VolumeSerialNumber == 0 || identity.FileId.Identifier == [0; 16] {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "session disk base does not expose a stable file identity",
        ));
    }
    let mut basic = FILE_BASIC_INFO::default();
    // SAFETY: `file` is a valid open handle and `basic` provides a correctly sized
    // output buffer for the requested information class.
    let queried = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle().cast(),
            FileBasicInfo,
            (&mut basic as *mut FILE_BASIC_INFO).cast(),
            mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if queried == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(SessionDiskFingerprint {
        len: metadata.len(),
        volume_serial: identity.VolumeSerialNumber,
        file_id: identity.FileId.Identifier,
        created: basic.CreationTime,
        modified: basic.LastWriteTime,
        changed: basic.ChangeTime,
        attributes: basic.FileAttributes,
    })
}

#[cfg(test)]
fn read_snapshot(path: &Path) -> io::Result<SessionSnapshot> {
    generation::decode(open_snapshot(path)?, generation::Access::Recover)
}

#[cfg(unix)]
fn open_snapshot(path: &Path) -> io::Result<File> {
    let file = match open_session_disk_file(path) {
        Ok(Some(file)) => file,
        Ok(None) => return Err(io::Error::from(io::ErrorKind::NotFound)),
        Err(error)
            if matches!(
                error.raw_os_error(),
                Some(code) if code == nix::errno::Errno::ELOOP as i32
                    || code == nix::errno::Errno::ENOTDIR as i32
            ) =>
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("session snapshot path cannot contain a symlink or non-directory component: {error}"),
            ));
        }
        Err(error) => return Err(error),
    };
    Ok(file)
}

#[cfg(not(unix))]
fn open_snapshot(path: &Path) -> io::Result<File> {
    let file = open_session_disk_file(path)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "session snapshot was removed before it could be read",
        )
    })?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::{SplitSnapshot, WindowManagerSnapshot};
    #[cfg(unix)]
    use std::io::Read as _;

    pub(super) fn snapshot(contents: &str) -> SessionSnapshot {
        SessionSnapshot {
            version: SESSION_SCHEMA_VERSION,
            generation: 0,
            opened_session: None,
            cwd: "/workspace".to_string(),
            saved_at_ms: 1,
            buffers: vec![SessionBufferSnapshot {
                directory: None,
                index: 0,
                path: None,
                contents: contents.to_string(),
                saved_contents: None,
                dirty: true,
                revision: 1,
                cursor_x: 0,
                cursor_y: 0,
                viewport_top: 0,
                undo_history: UndoHistory::default(),
                disk_contents: None,
            }],
            current_buffer_index: 0,
            window_layout: WindowManagerSnapshot {
                active_window_id: 0,
                root: SplitSnapshot::Window {
                    buffer_index: 0,
                    vtop: 0,
                    vleft: 0,
                    skipcol: 0,
                    wrap: true,
                    cx: 0,
                    cy: 0,
                    scroll_lines: None,
                    scroll_height: 0,
                    vx: 0,
                },
            },
            panels: PanelManagerSnapshot::default(),
            registers: HashMap::new(),
            jumps: Vec::new(),
            jump_index: 0,
            window_jumps: Vec::new(),
            local_marks: Vec::new(),
            global_marks: Vec::new(),
            special_marks: Vec::new(),
            last_visual_selections: Vec::new(),
            agent_transcript: None,
            agent_conversation: None,
            later_agent: None,
            inline_history: Default::default(),
            legacy_agent_workspace: None,
            agent_session_resumable: false,
            plugin_extensions: HashMap::new(),
            plugin_extensions_unsaved: false,
            legacy_extensions: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn unknown_top_level_session_fields_survive_for_plugin_migration() {
        let value = serde_json::to_value(snapshot("source")).unwrap();
        let mut object = value.as_object().unwrap().clone();
        object.insert(
            "former_plugin".to_string(),
            serde_json::json!({ "version": 1, "reviews": [1, 2] }),
        );

        let restored: SessionSnapshot =
            serde_json::from_value(serde_json::Value::Object(object)).unwrap();
        assert_eq!(
            restored.legacy_extensions.get("former_plugin"),
            Some(&serde_json::json!({ "version": 1, "reviews": [1, 2] }))
        );
        let encoded = serde_json::to_value(restored).unwrap();
        assert_eq!(
            encoded.get("former_plugin"),
            Some(&serde_json::json!({ "version": 1, "reviews": [1, 2] }))
        );
    }

    #[test]
    fn older_session_snapshots_default_missing_saved_contents() {
        let mut value = serde_json::to_value(snapshot("recovered")).unwrap();
        value["buffers"][0]
            .as_object_mut()
            .unwrap()
            .remove("saved_contents");
        let restored: SessionSnapshot = serde_json::from_value(value).unwrap();
        assert!(restored.buffers[0].saved_contents.is_none());
        assert!(crate::editor::Editor::buffers_from_session_snapshot(&restored)[0].is_dirty());
    }

    #[test]
    fn older_session_snapshots_default_missing_pane_state() {
        let mut value = serde_json::to_value(snapshot("source")).unwrap();
        value.as_object_mut().unwrap().remove("panels");

        let restored: SessionSnapshot = serde_json::from_value(value).unwrap();

        assert_eq!(restored.panels, PanelManagerSnapshot::default());
    }

    #[test]
    fn persisted_agent_conversation_keeps_its_thread_binding_and_clean_messages() {
        let mut snapshot = snapshot("source");
        let mut conversation = AgentConversationSnapshot::new("thread-1", "/workspace");
        conversation.append_user("turn-1", "Continue the refactor");
        conversation.append_agent_delta("turn-1", "Done.");
        snapshot.agent_conversation = Some(conversation.clone());
        snapshot.agent_session_resumable = true;

        let encoded = serde_json::to_vec(&snapshot).unwrap();
        let restored: SessionSnapshot = serde_json::from_slice(&encoded).unwrap();

        assert_eq!(restored.agent_conversation, Some(conversation));
        assert!(restored.agent_session_resumable);
    }

    #[test]
    fn crash_during_snapshot_keeps_a_loadable_generation() {
        let directory = tempfile::tempdir().unwrap();
        let store = SessionStore::new(directory.path());
        let mut first = snapshot("first");
        store.write(&mut first).unwrap();

        let mut second = snapshot("second");
        assert!(store
            .write_with_fault(&mut second, SnapshotFault::AfterRotate)
            .is_err());
        assert_eq!(store.load().unwrap().buffers[0].contents, "first");

        store.write(&mut second).unwrap();
        assert_eq!(store.load().unwrap().buffers[0].contents, "second");
    }

    #[test]
    fn future_snapshot_versions_fail_without_mutation() {
        let directory = tempfile::tempdir().unwrap();
        let store = SessionStore::new(directory.path());
        let mut future = snapshot("future");
        future.version = SESSION_SCHEMA_VERSION + 1;
        fs::create_dir_all(directory.path()).unwrap();
        fs::write(store.latest_path(), serde_json::to_vec(&future).unwrap()).unwrap();

        let error = store.load().unwrap_err().to_string();
        assert!(error.contains("newer than supported"));

        let encoded = fs::read(store.latest_path()).unwrap();
        let mut replacement = snapshot("replacement");
        let error = store.write(&mut replacement).unwrap_err().to_string();
        assert!(error.contains("newer than supported"));
        assert_eq!(fs::read(store.latest_path()).unwrap(), encoded);
    }

    #[test]
    fn rotation_protects_either_future_generation_even_after_a_schema_change() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path());
        let valid = serde_json::to_vec(&snapshot("usable")).unwrap();
        let future = serde_json::to_vec(
            &serde_json::json!({"other":[true],"version":SESSION_SCHEMA_VERSION+1}),
        )
        .unwrap();
        for (latest, previous) in [(&future, &valid), (&valid, &future)] {
            fs::write(store.latest_path(), latest).unwrap();
            fs::write(store.previous_path(), previous).unwrap();
            assert_eq!(store.load().unwrap().buffers[0].contents, "usable");
            let error = store.write(&mut snapshot("replacement")).unwrap_err();
            assert!(
                error.to_string().contains("newer than supported"),
                "{error}"
            );
            assert_eq!(fs::read(store.latest_path()).unwrap(), *latest);
            assert_eq!(fs::read(store.previous_path()).unwrap(), *previous);
        }
    }

    #[test]
    fn another_writer_cannot_rotate_a_claimed_directory() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path());
        let mut first = snapshot("first");
        store
            .write_with_fault_and_directory_hook(&mut first, SnapshotFault::None, || {
                let error = store.write(&mut snapshot("competing")).unwrap_err();
                assert!(error.to_string().contains("being updated"), "{error}");
            })
            .unwrap();
        let mut next = snapshot("next");
        let before = next.generation;
        assert!(store
            .write_with_fault(&mut next, SnapshotFault::AfterRotate)
            .is_err());
        assert_eq!(next.generation, before);
        store.write(&mut next).unwrap();
        assert_eq!(next.generation, first.generation + 1);
    }

    #[test]
    fn corrupt_latest_never_replaces_the_last_known_good_snapshot() {
        let directory = tempfile::tempdir().unwrap();
        let store = SessionStore::new(directory.path());
        let mut first = snapshot("first");
        let mut second = snapshot("second");
        store.write(&mut first).unwrap();
        store.write(&mut second).unwrap();
        fs::write(store.latest_path(), b"not a snapshot").unwrap();

        let mut third = snapshot("third");
        store.write(&mut third).unwrap();

        assert_eq!(store.load().unwrap().buffers[0].contents, "third");
        let previous = read_snapshot(&store.previous_path()).unwrap();
        assert_eq!(previous.buffers[0].contents, "first");
    }

    #[test]
    fn empty_latest_snapshot_falls_back_to_the_previous_snapshot() {
        let directory = tempfile::tempdir().unwrap();
        let store = SessionStore::new(directory.path());
        store.write(&mut snapshot("known good")).unwrap();
        store.write(&mut snapshot("empty latest")).unwrap();
        let mut latest: serde_json::Value =
            serde_json::from_slice(&fs::read(store.latest_path()).unwrap()).unwrap();
        latest["buffers"] = serde_json::json!([]);
        fs::write(store.latest_path(), serde_json::to_vec(&latest).unwrap()).unwrap();

        let recovered = store.load().unwrap();
        let latest_recovered = SessionStore::load_latest(directory.path()).unwrap();

        assert_eq!(recovered.buffers[0].contents, "known good");
        assert_eq!(latest_recovered.buffers[0].contents, "known good");
    }

    #[test]
    fn corrupt_undo_trees_do_not_cost_the_newest_text() {
        use crate::undo::{CursorSnapshot, TextRange};

        for corruption in [
            "current",
            "parent",
            "child",
            "root",
            "branch",
            "duplicate",
            "line",
            "column",
            "revision",
            "current_revision",
            "child_revision",
            "active_revision",
        ] {
            let directory = tempfile::tempdir().unwrap();
            let store = SessionStore::new(directory.path());
            store.write(&mut snapshot("known good")).unwrap();
            let mut latest = snapshot("newest text");
            let history = &mut latest.buffers[0].undo_history;
            history.begin_transaction("insert", CursorSnapshot::default());
            history.record_replace(
                TextRange::insertion(TextPosition::default()),
                /*start_char*/ 0,
                String::new(),
                "x".to_string(),
            );
            history.commit_transaction(CursorSnapshot::default());
            history.begin_transaction("insert", CursorSnapshot::default());
            history.record_replace(
                TextRange::insertion(TextPosition::new(/*line*/ 0, /*character*/ 1)),
                /*start_char*/ 1,
                String::new(),
                "y".to_string(),
            );
            history.commit_transaction(CursorSnapshot::default());
            store.write(&mut latest).unwrap();
            let mut encoded: serde_json::Value =
                serde_json::from_slice(&fs::read(store.latest_path()).unwrap()).unwrap();
            let history = &mut encoded["buffers"][0]["undo_history"];
            match corruption {
                "current" => history["current"] = serde_json::json!(999),
                "parent" => history["nodes"][1]["parent"] = serde_json::json!(999),
                "child" => history["nodes"][0]["children"] = serde_json::json!([0]),
                "root" => history["root_children"] = serde_json::json!([999]),
                "branch" => {
                    history["branch_selection"] =
                        serde_json::json!({ (usize::MAX.to_string()): 999 });
                }
                "duplicate" => {
                    history["nodes"][1]["transaction"]["id"] =
                        history["nodes"][0]["transaction"]["id"].clone();
                }
                "line" => {
                    history["nodes"][0]["transaction"]["edits"][0]["range"] = serde_json::json!({
                        "start": { "line": usize::MAX, "character": 0 },
                        "end": { "line": usize::MAX, "character": 0 }
                    });
                    history["nodes"][0]["transaction"]["edits"][0]["new_text"] =
                        serde_json::json!("\n");
                }
                "column" => {
                    history["nodes"][0]["transaction"]["edits"][0]["range"] = serde_json::json!({
                        "start": { "line": 0, "character": usize::MAX },
                        "end": { "line": 0, "character": usize::MAX }
                    });
                }
                "revision" => history["next_revision"] = serde_json::json!(u64::MAX),
                "current_revision" => history["current_revision"] = serde_json::json!(1),
                "child_revision" => {
                    history["nodes"][1]["transaction"]["before_revision"] = serde_json::json!(0);
                }
                "active_revision" => {
                    history["active_transaction"] = history["nodes"][1]["transaction"].clone();
                    history["active_transaction"]["before_revision"] = serde_json::json!(1);
                    history["active_transaction"]["after_revision"] = serde_json::json!(1);
                }
                _ => unreachable!(),
            }
            fs::write(store.latest_path(), serde_json::to_vec(&encoded).unwrap()).unwrap();

            let recovered = store.load().unwrap();
            let latest_recovered = SessionStore::load_latest(directory.path()).unwrap();

            for recovered in [recovered, latest_recovered] {
                let buffer = &recovered.buffers[0];
                assert_eq!(buffer.contents, "newest text", "{corruption}");
                assert_eq!(buffer.undo_history.node_count(), 0, "{corruption}");
            }

            store.write(&mut snapshot("replacement")).unwrap();
            assert_eq!(
                store.load().unwrap().buffers[0].contents,
                "replacement",
                "{corruption}"
            );
        }
    }

    #[test]
    fn failed_temporary_write_is_removed() {
        let directory = tempfile::tempdir().unwrap();
        let store = SessionStore::new(directory.path());
        let mut value = snapshot("temporary");

        assert!(store
            .write_with_fault(&mut value, SnapshotFault::AfterTempSync)
            .is_err());
        let temporary_files = fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name.to_string_lossy().ends_with(".tmp"))
            .collect::<Vec<_>>();
        assert!(temporary_files.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_to_write_through_a_symlinked_snapshot_directory() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("target");
        fs::create_dir(&target).unwrap();
        let link = directory.path().join("sessions");
        symlink(&target, &link).unwrap();
        let store = SessionStore::new(&link);
        let mut value = snapshot("private");

        let error = store.write(&mut value).unwrap_err().to_string();

        assert!(error.contains("must not be a symlink"));
        assert!(!target.join("latest.json").exists());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_to_write_through_a_symlinked_snapshot_ancestor() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("target");
        fs::create_dir(&target).unwrap();
        let link = directory.path().join("linked");
        symlink(&target, &link).unwrap();
        let store = SessionStore::new(link.join("sessions/editor-one"));
        let mut value = snapshot("private");

        let error = store.write(&mut value).unwrap_err().to_string();

        assert!(error.contains("must not be a symlink"), "{error}");
        assert!(!target.join("sessions").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_replaced_snapshot_ancestor_cannot_redirect_rotation_or_temporary_cleanup() {
        use std::os::unix::fs::symlink;

        for fault in [
            SnapshotFault::None,
            SnapshotFault::AfterTempSync,
            SnapshotFault::AfterRotate,
        ] {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path().join("sessions");
            let moved_root = directory.path().join("original-sessions");
            let outside = directory.path().join("outside");
            let outside_owner = outside.join("editor-one");
            fs::create_dir_all(&outside_owner).unwrap();
            fs::write(outside_owner.join("latest.json"), b"outside latest").unwrap();
            fs::write(outside_owner.join("previous.json"), b"outside previous").unwrap();
            let store = SessionStore::for_owner(&root, "editor-one").unwrap();
            store.write(&mut snapshot("first")).unwrap();
            store.write(&mut snapshot("second")).unwrap();
            let mut third = snapshot("third");

            let result = store.write_with_fault_and_directory_hook(&mut third, fault, || {
                fs::rename(&root, &moved_root).unwrap();
                symlink(&outside, &root).unwrap();
            });

            assert_eq!(result.is_ok(), fault == SnapshotFault::None, "{fault:?}");
            assert_eq!(
                fs::read(outside_owner.join("latest.json")).unwrap(),
                b"outside latest",
                "{fault:?}"
            );
            assert_eq!(
                fs::read(outside_owner.join("previous.json")).unwrap(),
                b"outside previous",
                "{fault:?}"
            );
            let original_owner = moved_root.join("editor-one");
            let temporary_files = fs::read_dir(&original_owner)
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .filter(|name| name.to_string_lossy().ends_with(".tmp"))
                .collect::<Vec<_>>();
            assert!(temporary_files.is_empty(), "{fault:?}");
            match fault {
                SnapshotFault::None => {
                    assert_eq!(
                        read_snapshot(&original_owner.join("latest.json"))
                            .unwrap()
                            .buffers[0]
                            .contents,
                        "third"
                    );
                    assert_eq!(
                        read_snapshot(&original_owner.join("previous.json"))
                            .unwrap()
                            .buffers[0]
                            .contents,
                        "second"
                    );
                }
                SnapshotFault::AfterTempSync => {
                    assert_eq!(
                        read_snapshot(&original_owner.join("latest.json"))
                            .unwrap()
                            .buffers[0]
                            .contents,
                        "second"
                    );
                    assert_eq!(
                        read_snapshot(&original_owner.join("previous.json"))
                            .unwrap()
                            .buffers[0]
                            .contents,
                        "first"
                    );
                }
                SnapshotFault::AfterRotate => {
                    assert!(!original_owner.join("latest.json").exists());
                    assert_eq!(
                        read_snapshot(&original_owner.join("previous.json"))
                            .unwrap()
                            .buffers[0]
                            .contents,
                        "second"
                    );
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn unsafe_snapshot_files_fail_closed_for_load_write_and_resume() {
        use nix::{sys::stat::Mode, unistd::mkfifo};
        use std::os::unix::fs::symlink;

        for source in ["symlink", "fifo", "oversized"] {
            let directory = tempfile::tempdir().unwrap();
            let store = SessionStore::new(directory.path());
            let latest = store.latest_path();
            let outside = directory.path().join("outside.json");
            fs::write(&outside, b"outside secret").unwrap();
            match source {
                "symlink" => symlink(&outside, &latest).unwrap(),
                "fifo" => mkfifo(&latest, Mode::S_IRUSR | Mode::S_IWUSR).unwrap(),
                "oversized" => File::create(&latest)
                    .unwrap()
                    .set_len(MAX_SESSION_SNAPSHOT_BYTES + 1)
                    .unwrap(),
                _ => unreachable!(),
            }

            let read_error = read_snapshot(&latest).unwrap_err();
            assert_eq!(read_error.kind(), io::ErrorKind::InvalidData, "{source}");
            let message = read_error.to_string();
            assert!(
                message.contains("symlink")
                    || message.contains("regular file")
                    || message.contains("recovery limit"),
                "{source}: {message}"
            );
            assert!(store.load().is_err(), "{source}");
            assert!(
                SessionStore::load_latest(directory.path()).is_err(),
                "{source}"
            );

            let mut replacement = snapshot("replacement");
            let write_error = store.write(&mut replacement).unwrap_err().to_string();
            assert!(
                write_error.contains("cannot replace the latest session snapshot"),
                "{source}: {write_error}"
            );
            assert_eq!(fs::read(&outside).unwrap(), b"outside secret", "{source}");

            fs::write(
                store.previous_path(),
                serde_json::to_vec(&snapshot("known good")).unwrap(),
            )
            .unwrap();
            assert_eq!(
                store.load().unwrap().buffers[0].contents,
                "known good",
                "{source}"
            );
            assert_eq!(
                SessionStore::load_latest_with_store(directory.path())
                    .unwrap()
                    .1
                    .buffers[0]
                    .contents,
                "known good",
                "{source}"
            );

            store.write(&mut replacement).unwrap();
            assert_eq!(
                store.load().unwrap().buffers[0].contents,
                "replacement",
                "{source}"
            );
            assert_eq!(fs::read(&outside).unwrap(), b"outside secret", "{source}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_session_handle_validates_expected_regular_file_kind() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("snapshot.json");
        fs::write(&path, b"snapshot").unwrap();
        let file = File::open(path).unwrap();

        validate_windows_session_handle(
            &file,
            Some(/*is_directory*/ false),
            /*allow_reparse*/ false,
            &"regular snapshot",
        )
        .unwrap();

        let error = validate_windows_session_handle(
            &file,
            Some(/*is_directory*/ true),
            /*allow_reparse*/ false,
            &"directory snapshot",
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[cfg(windows)]
    #[test]
    fn portable_snapshot_replaces_a_file_symlink_but_rejects_a_directory_symlink() {
        use std::os::windows::fs::{symlink_dir, symlink_file};

        for source in ["file", "directory"] {
            let directory = tempfile::tempdir().unwrap();
            let store = SessionStore::new(directory.path());
            let latest = store.latest_path();
            let outside = directory.path().join("outside");
            let link = match source {
                "file" => {
                    fs::write(&outside, b"outside secret").unwrap();
                    symlink_file(&outside, &latest)
                }
                "directory" => {
                    fs::create_dir(&outside).unwrap();
                    fs::write(outside.join("secret"), b"outside secret").unwrap();
                    symlink_dir(&outside, &latest)
                }
                _ => unreachable!(),
            };
            if let Err(error) = link {
                use windows_sys::Win32::Foundation::ERROR_PRIVILEGE_NOT_HELD;
                assert!(
                    error.kind() == io::ErrorKind::PermissionDenied
                        || error.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD as i32),
                    "{error}"
                );
                eprintln!("symlink fixture requires Windows symbolic link privilege: {error}");
                return;
            }
            fs::write(
                store.previous_path(),
                serde_json::to_vec(&snapshot("known good")).unwrap(),
            )
            .unwrap();
            assert_eq!(store.load().unwrap().buffers[0].contents, "known good");

            let mut replacement = snapshot("replacement");
            let write = store.write(&mut replacement);
            if source == "file" {
                write.unwrap();
                assert_eq!(store.load().unwrap().buffers[0].contents, "replacement");
                assert_eq!(fs::read(&outside).unwrap(), b"outside secret");
            } else {
                let error = write.unwrap_err().to_string();
                assert!(error.contains("directory reparse point"), "{error}");
                assert_eq!(fs::read(outside.join("secret")).unwrap(), b"outside secret");
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_snapshot_rotates_and_replaces_read_only_generations() {
        let directory = tempfile::tempdir().unwrap();
        let store = SessionStore::new(directory.path().join("sessions"));
        store.write(&mut snapshot("first")).unwrap();
        store.write(&mut snapshot("second")).unwrap();
        let latest = store.latest_path();
        let previous = store.previous_path();
        for path in [&latest, &previous] {
            let mut permissions = fs::metadata(path).unwrap().permissions();
            permissions.set_readonly(true);
            fs::set_permissions(path, permissions).unwrap();
        }

        store.write(&mut snapshot("third")).unwrap();

        assert_eq!(store.load().unwrap().buffers[0].contents, "third");
        assert_eq!(
            read_snapshot(&previous).unwrap().buffers[0].contents,
            "second"
        );
        for path in [&latest, &previous] {
            let mut permissions = fs::metadata(path).unwrap().permissions();
            permissions.set_readonly(true);
            fs::set_permissions(path, permissions).unwrap();
        }
        let write_directory = SnapshotWriteDirectory::open(&store).unwrap();
        write_directory
            .rename("latest.json", "previous.json")
            .unwrap();
        drop(write_directory);

        assert!(!latest.exists());
        assert_eq!(
            read_snapshot(&previous).unwrap().buffers[0].contents,
            "third"
        );
        let mut permissions = fs::metadata(&previous).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(&previous, permissions).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_snapshots_traverse_a_non_listable_ancestor() {
        use std::os::windows::fs::OpenOptionsExt as _;

        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_GENERIC_READ, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
            FILE_SHARE_WRITE, FILE_TRAVERSE, WRITE_DAC,
        };

        let directory = tempfile::tempdir().unwrap();
        let ancestor = directory.path().join("ancestor");
        let root = ancestor.join("sessions");
        fs::create_dir_all(&root).unwrap();
        let ancestor_handle = OpenOptions::new()
            .access_mode(FILE_TRAVERSE | FILE_READ_ATTRIBUTES | WRITE_DAC)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(&ancestor)
            .unwrap();
        let current_user = windows_current_user_sid_string().unwrap();
        set_windows_session_dacl(
            &ancestor_handle,
            &format!("D:P(A;;0x001400A0;;;{current_user})"),
        )
        .unwrap();
        let error = OpenOptions::new()
            .access_mode(FILE_GENERIC_READ)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(&ancestor)
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
        let store = SessionStore::for_owner(&root, "editor-one").unwrap();

        store
            .write(&mut snapshot("recoverable through traverse-only ancestor"))
            .unwrap();

        assert_eq!(
            store.load().unwrap().buffers[0].contents,
            "recoverable through traverse-only ancestor"
        );
        protect_windows_session_handle(&ancestor_handle, /*inherit*/ true).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_snapshot_pins_every_ancestor_during_generation_rotation() {
        use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("sessions");
        let moved_root = directory.path().join("moved-sessions");
        let outside = directory.path().join("outside/editor-one");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("latest.json"), b"outside latest").unwrap();
        fs::write(outside.join("previous.json"), b"outside previous").unwrap();
        let store = SessionStore::for_owner(&root, "editor-one").unwrap();
        store.write(&mut snapshot("first")).unwrap();
        store.write(&mut snapshot("second")).unwrap();
        let mut third = snapshot("third");

        store
            .write_with_fault_and_directory_hook(&mut third, SnapshotFault::None, || {
                let error = fs::rename(&root, &moved_root).unwrap_err();
                assert_eq!(
                    error.raw_os_error(),
                    Some(ERROR_SHARING_VIOLATION as i32),
                    "{error}"
                );
            })
            .unwrap();

        assert!(!moved_root.exists());
        assert_eq!(
            fs::read(outside.join("latest.json")).unwrap(),
            b"outside latest"
        );
        assert_eq!(
            fs::read(outside.join("previous.json")).unwrap(),
            b"outside previous"
        );
        assert_eq!(store.load().unwrap().buffers[0].contents, "third");
    }

    #[cfg(windows)]
    #[test]
    fn windows_snapshots_have_a_protected_user_only_dacl() {
        use std::{os::windows::fs::OpenOptionsExt as _, os::windows::io::AsRawHandle as _};

        use windows_sys::Win32::{
            Foundation::LocalFree,
            Security::{
                Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
                GetAce, GetSecurityDescriptorControl, ACCESS_ALLOWED_ACE,
                DACL_SECURITY_INFORMATION, SE_DACL_PROTECTED,
            },
            Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS,
        };

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("sessions");
        let owner = root.join("editor-one");
        let store = SessionStore::for_owner(&root, "editor-one").unwrap();
        store
            .write(&mut snapshot("private transcript and unsaved source"))
            .unwrap();
        let current_user = windows_current_user_sid_string().unwrap();

        for path in [&root, &owner, &store.latest_path()] {
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(path)
                .unwrap();
            let mut descriptor = std::ptr::null_mut();
            let mut dacl = std::ptr::null_mut();
            // SAFETY: `file` is a valid handle and the pointers receive system-owned
            // descriptor storage that is released below.
            let status = unsafe {
                GetSecurityInfo(
                    file.as_raw_handle().cast(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut dacl,
                    std::ptr::null_mut(),
                    &mut descriptor,
                )
            };
            assert_eq!(status, 0, "{}", path.display());
            assert!(!descriptor.is_null(), "{}", path.display());
            assert!(!dacl.is_null(), "{}", path.display());
            let mut control = 0;
            let mut revision = 0;
            // SAFETY: `descriptor` is valid until `LocalFree` below.
            let controlled =
                unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) };
            assert_ne!(controlled, 0, "{}", path.display());
            assert_ne!(control & SE_DACL_PROTECTED, 0, "{}", path.display());
            // SAFETY: `dacl` points into `descriptor` and is valid for this scope.
            assert_eq!(unsafe { (*dacl).AceCount }, 1, "{}", path.display());
            let mut raw_ace = std::ptr::null_mut();
            // SAFETY: the ACL has exactly one ACE, so index zero is valid.
            let found = unsafe { GetAce(dacl, 0, &mut raw_ace) };
            assert_ne!(found, 0, "{}", path.display());
            assert!(!raw_ace.is_null(), "{}", path.display());
            let ace = raw_ace.cast::<ACCESS_ALLOWED_ACE>();
            // SAFETY: `GetAce` returned a valid access-allowed ACE emitted by the
            // user-only security descriptor used for session snapshots.
            let ace_user =
                unsafe { windows_sid_string(std::ptr::addr_of_mut!((*ace).SidStart).cast()) }
                    .unwrap();
            assert_eq!(ace_user, current_user, "{}", path.display());
            assert_ne!(unsafe { (*ace).Mask }, 0, "{}", path.display());
            // SAFETY: `descriptor` was allocated by `GetSecurityInfo`.
            unsafe { LocalFree(descriptor.cast()) };
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_disk_fingerprints_reject_a_same_length_replacement_with_preserved_times() {
        use std::{mem, os::windows::io::AsRawHandle as _};

        use windows_sys::Win32::Storage::FileSystem::{
            FileBasicInfo, GetFileInformationByHandleEx, SetFileInformationByHandle,
            FILE_BASIC_INFO,
        };

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("buffer.txt");
        let replacement = directory.path().join("replacement.txt");
        fs::write(&path, b"base\n").unwrap();
        let original = capture_session_disk_fingerprint(&path).unwrap().unwrap();
        let file = OpenOptions::new().read(true).open(&path).unwrap();
        let mut basic = FILE_BASIC_INFO::default();
        // SAFETY: `file` is valid and `basic` is a correctly sized output buffer.
        let queried = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle().cast(),
                FileBasicInfo,
                (&mut basic as *mut FILE_BASIC_INFO).cast(),
                mem::size_of::<FILE_BASIC_INFO>() as u32,
            )
        };
        assert_ne!(queried, 0);
        drop(file);
        fs::write(&replacement, b"edit\n").unwrap();
        let replacement_file = OpenOptions::new().write(true).open(&replacement).unwrap();
        // SAFETY: `replacement_file` is valid and `basic` is a correctly sized input
        // buffer containing the original timestamps.
        let preserved = unsafe {
            SetFileInformationByHandle(
                replacement_file.as_raw_handle().cast(),
                FileBasicInfo,
                (&basic as *const FILE_BASIC_INFO).cast(),
                mem::size_of::<FILE_BASIC_INFO>() as u32,
            )
        };
        assert_ne!(preserved, 0);
        drop(replacement_file);
        fs::remove_file(&path).unwrap();
        fs::rename(&replacement, &path).unwrap();

        let current = capture_session_disk_fingerprint(&path).unwrap().unwrap();
        assert_eq!(current.len, original.len);
        assert_eq!(current.modified, original.modified);
        assert_ne!(current.file_id, original.file_id);
        assert!(read_session_disk_contents(&path, original).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn snapshots_are_owner_only() {
        use std::os::unix::fs::PermissionsExt as _;

        let directory = tempfile::tempdir().unwrap();
        let store = SessionStore::new(directory.path().join("sessions"));
        let mut value = snapshot("private");
        store.write(&mut value).unwrap();

        assert_eq!(
            fs::metadata(store.latest_path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );

        let temporary = directory.path().join("existing.tmp");
        fs::write(&temporary, b"existing").unwrap();
        fs::set_permissions(&temporary, fs::Permissions::from_mode(0o666)).unwrap();
        let write_directory =
            SnapshotWriteDirectory::open(&SessionStore::new(directory.path())).unwrap();
        assert_eq!(
            write_directory
                .create("existing.tmp", Creation::Temporary)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&temporary).unwrap(), b"existing");
    }

    #[cfg(unix)]
    #[test]
    fn namespaced_snapshot_roots_are_owner_only() {
        use std::os::unix::fs::PermissionsExt as _;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("sessions");
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        let store = SessionStore::for_owner(&root, "editor-one").unwrap();
        let mut value = snapshot("private");

        store.write(&mut value).unwrap();

        assert_eq!(
            fs::metadata(&root).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(root.join("editor-one"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(store.latest_path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    #[test]
    fn an_external_edit_after_snapshot_freeze_cannot_hide_disk_divergence() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("buffer.txt");
        fs::write(&path, "base\n").unwrap();
        let fingerprint = capture_session_disk_fingerprint(&path).unwrap().unwrap();
        let replacement = directory.path().join("replacement.txt");
        fs::write(&replacement, "edit\n").unwrap();
        fs::rename(replacement, &path).unwrap();
        let mut value = snapshot("unsaved buffer\n");
        value.buffers[0].path = Some(path.to_string_lossy().into_owned());
        value.buffers[0].disk_contents = read_session_disk_contents(&path, fingerprint).ok();

        assert!(value.buffers[0].disk_contents.is_none());
        let divergences = detect_disk_divergence(&value);
        assert_eq!(divergences.len(), 1);
        assert!(divergences[0].diff.contains("edit"));
    }

    #[test]
    fn unchanged_regular_disk_bases_are_read_within_the_snapshot_bound() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("buffer.txt");
        fs::write(&path, "stable\n").unwrap();
        let fingerprint = capture_session_disk_fingerprint(&path).unwrap().unwrap();

        assert_eq!(
            read_session_disk_contents(&path, fingerprint).unwrap(),
            "stable\n"
        );

        fs::write(
            &path,
            vec![b'x'; (MAX_SESSION_DISK_CONTENT_BYTES + 1) as usize],
        )
        .unwrap();
        assert!(capture_session_disk_fingerprint(&path).is_err());
        let mut value = snapshot("unsaved buffer\n");
        value.buffers[0].path = Some(path.to_string_lossy().into_owned());
        value.buffers[0].disk_contents = None;
        let divergences = detect_disk_divergence(&value);
        assert_eq!(divergences.len(), 1);
        assert!(divergences[0]
            .diff
            .contains("current disk could not be read safely"));
    }

    #[cfg(unix)]
    #[test]
    fn unsafe_backing_files_fail_closed_during_resume_divergence_checks() {
        use nix::{sys::stat::Mode, unistd::mkfifo};
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("target.txt");
        fs::write(&target, "outside\n").unwrap();
        let symlink_path = directory.path().join("link.txt");
        symlink(&target, &symlink_path).unwrap();
        let fifo_path = directory.path().join("blocked.fifo");
        mkfifo(&fifo_path, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();

        for path in [symlink_path, fifo_path] {
            assert!(capture_session_disk_fingerprint(&path).is_err());
            let mut value = snapshot("unsaved buffer\n");
            value.buffers[0].path = Some(path.to_string_lossy().into_owned());
            value.buffers[0].disk_contents = None;

            let divergences = detect_disk_divergence(&value);
            assert_eq!(divergences.len(), 1);
            assert!(divergences[0]
                .diff
                .contains("current disk could not be read safely"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_replaced_ancestor_cannot_escape_snapshot_reads_or_resume_divergence() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let workspace = directory.path().join("workspace");
        let source = workspace.join("source");
        let moved_source = workspace.join("original-source");
        let outside = directory.path().join("outside");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir(&outside).unwrap();
        let path = source.join("buffer.txt");
        fs::write(&path, "trusted base\n").unwrap();
        fs::write(outside.join("buffer.txt"), "outside secret\n").unwrap();
        let fingerprint = capture_session_disk_fingerprint(&path).unwrap().unwrap();

        fs::rename(&source, moved_source).unwrap();
        symlink(&outside, &source).unwrap();

        assert!(capture_session_disk_fingerprint(&path).is_err());
        assert!(read_session_disk_contents(&path, fingerprint).is_err());
        let mut value = snapshot("unsaved buffer\n");
        value.buffers[0].path = Some(path.to_string_lossy().into_owned());
        value.buffers[0].disk_contents = None;
        let divergences = detect_disk_divergence(&value);
        assert_eq!(divergences.len(), 1);
        assert!(divergences[0]
            .diff
            .contains("current disk could not be read safely"));
        assert!(!divergences[0].diff.contains("outside secret"));
    }

    #[cfg(unix)]
    #[test]
    fn a_parent_component_cannot_hide_a_symlinked_snapshot_ancestor() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let workspace = directory.path().join("workspace");
        let outside = directory.path().join("outside");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(workspace.join("child")).unwrap();
        fs::create_dir_all(outside.join("child")).unwrap();
        fs::write(workspace.join("buffer.txt"), "workspace base\n").unwrap();
        fs::write(outside.join("buffer.txt"), "outside secret\n").unwrap();
        symlink(outside.join("child"), workspace.join("linked")).unwrap();

        let safe_path = workspace.join("child/../buffer.txt");
        let fingerprint = capture_session_disk_fingerprint(&safe_path)
            .unwrap()
            .unwrap();
        assert_eq!(
            read_session_disk_contents(&safe_path, fingerprint).unwrap(),
            "workspace base\n"
        );
        let mut renamed = false;
        let mut file = open_session_disk_file_with_component_hook(&safe_path, |is_parent, _| {
            if is_parent {
                fs::rename(workspace.join("child"), outside.join("moved-child")).unwrap();
                renamed = true;
            }
        })
        .unwrap()
        .unwrap();
        let mut contents = String::new();
        file.read_to_string(&mut contents).unwrap();
        assert!(renamed);
        assert_eq!(contents, "workspace base\n");

        let path = workspace.join("linked/../buffer.txt");
        assert_eq!(fs::read_to_string(&path).unwrap(), "outside secret\n");
        let error = capture_session_disk_fingerprint(&path).unwrap_err();
        assert!(matches!(
            error.raw_os_error(),
            Some(code) if code == nix::errno::Errno::ELOOP as i32
                || code == nix::errno::Errno::ENOTDIR as i32
        ));

        let mut value = snapshot("unsaved buffer\n");
        value.buffers[0].path = Some(path.to_string_lossy().into_owned());
        value.buffers[0].disk_contents = None;
        let divergences = detect_disk_divergence(&value);
        assert_eq!(divergences.len(), 1);
        assert!(divergences[0]
            .diff
            .contains("current disk could not be read safely"));
        assert!(!divergences[0].diff.contains("outside secret"));
    }

    #[cfg(unix)]
    #[test]
    fn deeply_nested_snapshot_paths_keep_one_directory_descriptor() {
        let directory = tempfile::tempdir().unwrap();
        let mut parent = directory.path().to_path_buf();
        for index in 0..96 {
            parent.push(format!("d{index}"));
            fs::create_dir(&parent).unwrap();
        }
        let path = parent.join("buffer.txt");
        fs::write(&path, "deep base\n").unwrap();
        let mut maximum_directories = 0;

        let mut file = open_session_disk_file_with_component_hook(&path, |is_parent, held| {
            assert!(!is_parent);
            maximum_directories = maximum_directories.max(held);
        })
        .unwrap()
        .unwrap();
        let mut contents = String::new();
        file.read_to_string(&mut contents).unwrap();

        assert_eq!(maximum_directories, 1);
        assert_eq!(contents, "deep base\n");

        fs::create_dir(parent.join("child")).unwrap();
        let parent_path = parent.join("child/../buffer.txt");
        maximum_directories = 0;
        let mut file = open_session_disk_file_with_component_hook(&parent_path, |_, held| {
            maximum_directories = maximum_directories.max(held);
        })
        .unwrap()
        .unwrap();
        contents.clear();
        file.read_to_string(&mut contents).unwrap();

        assert_eq!(maximum_directories, 2);
        assert_eq!(contents, "deep base\n");
    }

    #[cfg(unix)]
    #[test]
    fn deeply_nested_snapshot_writes_keep_one_directory_descriptor() {
        let directory = tempfile::tempdir().unwrap();
        let mut parent = directory.path().to_path_buf();
        for index in 0..96 {
            parent.push(format!("d{index}"));
        }
        let mut maximum_directories = 0;

        let opened =
            open_or_create_session_directory_with_component_hook(&parent, |is_parent, held| {
                assert!(!is_parent);
                maximum_directories = maximum_directories.max(held);
            })
            .unwrap();
        drop(opened);

        assert_eq!(maximum_directories, 1);
        let store = SessionStore::new(&parent);
        store.write(&mut snapshot("deep snapshot")).unwrap();
        assert_eq!(store.load().unwrap().buffers[0].contents, "deep snapshot");

        let parent_path = parent.join("child/..");
        maximum_directories = 0;
        let opened =
            open_or_create_session_directory_with_component_hook(&parent_path, |_, held| {
                maximum_directories = maximum_directories.max(held);
            })
            .unwrap();
        drop(opened);

        assert_eq!(maximum_directories, 2);
        let store = SessionStore::new(&parent_path);
        store.write(&mut snapshot("parent snapshot")).unwrap();
        assert_eq!(
            SessionStore::new(&parent).load().unwrap().buffers[0].contents,
            "parent snapshot"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn snapshot_reads_preserve_the_macos_var_alias() {
        let directory = tempfile::tempdir().unwrap();
        let physical = fs::canonicalize(directory.path()).unwrap();
        let remainder = physical
            .strip_prefix("/private/var")
            .expect("macOS temporary directory should be under /private/var");
        let alias = Path::new("/var").join(remainder).join("buffer.txt");
        fs::write(physical.join("buffer.txt"), "trusted base\n").unwrap();

        let fingerprint = capture_session_disk_fingerprint(&alias).unwrap().unwrap();

        assert_eq!(
            read_session_disk_contents(&alias, fingerprint).unwrap(),
            "trusted base\n"
        );
    }

    #[test]
    fn owner_namespaces_are_independent_and_resume_loads_the_latest() {
        let directory = tempfile::tempdir().unwrap();
        let first = SessionStore::for_owner(directory.path(), "editor-one").unwrap();
        let second = SessionStore::for_owner(directory.path(), "detached-work").unwrap();
        let mut older = snapshot("older");
        older.saved_at_ms = 10;
        let mut newer = snapshot("newer");
        newer.saved_at_ms = 20;

        first.write(&mut older).unwrap();
        second.write(&mut newer).unwrap();

        assert_eq!(first.load().unwrap().buffers[0].contents, "older");
        assert_eq!(second.load().unwrap().buffers[0].contents, "newer");
        assert_eq!(
            SessionStore::load_latest(directory.path()).unwrap().buffers[0].contents,
            "newer"
        );
        assert_ne!(first.latest_path(), second.latest_path());
    }

    #[test]
    fn a_running_editor_keeps_others_out_of_its_recovery_session() {
        let root = tempfile::tempdir().unwrap();
        let editor = SessionStore::for_owner(root.path(), "editor-one")
            .unwrap()
            .for_editor();
        editor.write(&mut snapshot("live")).unwrap();
        // The claim holds between writes, not only while one is in progress.
        let error = SessionStore::resume_for_editor(root.path()).unwrap_err();
        assert!(error.to_string().contains("already open"), "{error}");
        let intruder = SessionStore::for_owner(root.path(), "editor-one")
            .unwrap()
            .for_editor();
        assert!(intruder.write(&mut snapshot("intruder")).is_err());
        assert_eq!(editor.load().unwrap().buffers[0].contents, "live");

        drop(editor);
        let (resumed, mut work) = SessionStore::resume_for_editor(root.path()).unwrap();
        assert!(SessionStore::resume_for_editor(root.path()).is_err());
        work.buffers[0].contents = "resumed".into();
        resumed.write(&mut work).unwrap();
        // A background writer's clone keeps the claim until it finishes.
        let writer = resumed.clone();
        drop(resumed);
        assert!(SessionStore::resume_for_editor(root.path()).is_err());
        drop(writer);
        let (_, work) = SessionStore::resume_for_editor(root.path()).unwrap();
        assert_eq!(work.buffers[0].contents, "resumed");
    }

    #[test]
    fn resume_skips_an_open_session_only_for_other_unsaved_work() {
        let root = tempfile::tempdir().unwrap();
        let store = |owner| SessionStore::for_owner(root.path(), owner).unwrap();
        let mut old = snapshot("crashed");
        (old.saved_at_ms, old.buffers[0].dirty) = (1, false);
        store("editor-old").write(&mut old).unwrap();
        let open = store("editor-open").for_editor();
        let mut live = snapshot("live");
        (live.saved_at_ms, live.buffers[0].dirty) = (2, true);
        open.write(&mut live).unwrap();

        assert!(SessionStore::resume_for_editor(root.path()).is_err());
        old.buffers[0].dirty = true;
        store("editor-old").write(&mut old).unwrap();
        let (_, work) = SessionStore::resume_for_editor(root.path()).unwrap();
        assert_eq!(work.buffers[0].contents, "crashed");
    }

    #[test]
    fn a_detached_owner_leaves_unsaved_work_to_resume() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let start = || SessionStore::for_detached_owner(&root, "work").unwrap();
        let shared = root.join("detached-work");
        let write = |store: &SessionStore, contents: &str, dirty: bool| {
            let mut value = snapshot(contents);
            value.buffers[0].dirty = dirty;
            store.write(&mut value).unwrap();
        };

        // A clean end lets the next owner continue in the same folder.
        let (first, left) = start();
        assert_eq!((&first.directory, left), (&shared, false));
        write(&first, "saved", false);
        drop(first);
        let (crashed, left) = start();
        assert_eq!((&crashed.directory, left), (&shared, false));
        write(&crashed, "crashed", true);
        drop(crashed);

        let (next, left) = start();
        assert!(left);
        assert_ne!(next.directory, shared);
        for contents in ["one", "two", "three"] {
            write(&next, contents, true);
        }
        assert_eq!(
            cleanup::delete_old(&root, 0, std::time::SystemTime::now()).unwrap(),
            0
        );

        // The new owner still runs, so resuming offers the old work.
        let (resumed, work) = SessionStore::resume_for_editor(&root).unwrap();
        assert_eq!(resumed.directory, shared);
        assert_eq!(work.buffers[0].contents, "crashed");

        // While that editor has it open, there is nothing to resume.
        let (other, left) = start();
        assert!(!left);
        assert_ne!(other.directory, shared);

        write(&resumed, "crashed", false);
        drop((resumed, other));
        assert_eq!(start().0.directory, shared);
    }

    #[test]
    fn a_detached_owner_keeps_a_snapshot_it_cannot_read() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let shared = root.join("detached-work");
        fs::create_dir(&shared).unwrap();
        fs::write(shared.join(LATEST), "{").unwrap();

        let (store, left) = SessionStore::for_detached_owner(&root, "work").unwrap();
        assert!(!left);
        for contents in ["one", "two"] {
            store.write(&mut snapshot(contents)).unwrap();
        }
        assert_eq!(fs::read_to_string(shared.join(LATEST)).unwrap(), "{");
    }

    #[test]
    fn resume_prefers_older_dirty_work_and_reuses_its_owner_until_clean() {
        let directory = tempfile::tempdir().unwrap();
        let crashed = SessionStore::for_owner(directory.path(), "editor-crashed").unwrap();
        let newer = SessionStore::for_owner(directory.path(), "editor-newer").unwrap();
        let mut dirty = snapshot("unsaved work");
        dirty.saved_at_ms = 10;
        let mut clean = snapshot("newer clean");
        clean.saved_at_ms = 20;
        clean.buffers[0].dirty = false;

        crashed.write(&mut dirty).unwrap();
        newer.write(&mut clean).unwrap();

        let (resumed_store, mut resumed) =
            SessionStore::load_latest_with_store(directory.path()).unwrap();
        assert_eq!(resumed_store.latest_path(), crashed.latest_path());
        assert_eq!(resumed.buffers[0].contents, "unsaved work");

        resumed.buffers[0].contents = "saved work".to_string();
        resumed.buffers[0].dirty = false;
        resumed.saved_at_ms = 30;
        resumed_store.write(&mut resumed).unwrap();

        let repeated = SessionStore::load_latest(directory.path()).unwrap();
        assert_eq!(repeated.buffers[0].contents, "saved work");
        assert!(!repeated.buffers[0].dirty);
    }

    #[test]
    fn resume_still_loads_a_legacy_root_snapshot() {
        let directory = tempfile::tempdir().unwrap();
        let legacy = SessionStore::new(directory.path());
        let mut value = snapshot("legacy");
        legacy.write(&mut value).unwrap();

        assert_eq!(
            SessionStore::load_latest(directory.path()).unwrap().buffers[0].contents,
            "legacy"
        );
    }

    #[cfg(not(unix))]
    #[test]
    fn portable_snapshot_paths_reject_non_directory_ancestors_and_non_regular_files() {
        let directory = tempfile::tempdir().unwrap();
        let blocked = directory.path().join("blocked");
        fs::write(&blocked, "not a directory").unwrap();
        let store = SessionStore::for_owner(&blocked, "editor-one").unwrap();
        let mut value = snapshot("private buffer");

        let write_error = store.write(&mut value).unwrap_err().to_string();

        assert!(
            write_error.contains("non-directory component"),
            "{write_error}"
        );
        assert_eq!(fs::read_to_string(&blocked).unwrap(), "not a directory");

        let root = directory.path().join("sessions");
        fs::create_dir_all(root.join("editor-one/latest.json")).unwrap();
        let store = SessionStore::for_owner(&root, "editor-one").unwrap();
        let load_error = store.load().unwrap_err().to_string();
        assert!(load_error.contains("must be regular"), "{load_error}");

        let backing = directory.path().join("backing-directory");
        fs::create_dir(&backing).unwrap();
        let read_error = capture_session_disk_fingerprint(&backing).unwrap_err();
        assert_eq!(read_error.kind(), io::ErrorKind::InvalidData);
        assert!(read_error.to_string().contains("must be regular"));

        value.buffers[0].path = Some(backing.to_string_lossy().into_owned());
        value.buffers[0].disk_contents = Some("trusted base\n".to_string());
        let divergences = detect_disk_divergence(&value);
        assert_eq!(divergences.len(), 1);
        assert!(divergences[0]
            .diff
            .contains("current disk could not be read safely"));
    }

    #[test]
    fn owner_namespaces_reject_traversal() {
        let directory = tempfile::tempdir().unwrap();

        assert!(SessionStore::for_owner(directory.path(), "../outside").is_err());
        assert!(SessionStore::for_owner(directory.path(), ".").is_err());
        assert!(SessionStore::for_owner(directory.path(), "..").is_err());
    }
}
