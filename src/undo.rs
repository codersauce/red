//! Branch-preserving edit transactions, attribution, dirty-state revisions, and replay.
//!
//! One [`EditTransaction`] represents a logical undo step and contains ordered textual
//! replacements plus cursor state before and after the change. [`UndoHistory`] retains
//! sibling children when editing after an undo, so redo follows the selected branch
//! rather than discarding alternate history.
//!
//! [`TextPosition::character`] is a zero-based Unicode scalar index within a line, not a
//! UTF-8 byte, grapheme, terminal column, or LSP UTF-16 offset. Transactions record raw
//! replacements but do not notify external consumers; the editor owns notification,
//! anchor maintenance, rendering, and restoration around replay.

use std::collections::{HashMap, HashSet};

/// Which edge to follow in a document's branching history.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HistoryDirection {
    Undo,
    Redo,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
/// Identifies the subsystem responsible for one committed transaction.
pub enum EditOrigin {
    /// A change initiated directly by editor input or an explicit user command.
    User,
    /// An agent edit attributed to its Codex session and turn.
    Agent {
        /// Codex conversation that produced the edit.
        session_id: String,
        /// Turn within the conversation that produced the edit.
        turn_id: String,
    },
    /// A change requested by a named Husk plugin.
    Plugin {
        /// Registered plugin name.
        name: String,
    },
    /// A change returned by a named language server.
    Lsp {
        /// Managed language-server key.
        server: String,
    },
    /// A whole-document change returned by an external formatter.
    Formatter {
        /// Human-readable formatter name from the active language pack.
        name: String,
    },
}

/// Zero-based line and Unicode-scalar position used by the canonical edit boundary.
///
/// `character` is not a UTF-8 byte, user-perceived grapheme, terminal column, or UTF-16
/// code-unit offset. Callers crossing one of those boundaries must convert explicitly.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Default,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct TextPosition {
    /// Zero-based logical line.
    pub line: usize,
    /// Zero-based Unicode scalar index within `line`.
    pub character: usize,
}

impl TextPosition {
    /// Creates a position from a line and Unicode scalar index.
    pub fn new(line: usize, character: usize) -> Self {
        Self { line, character }
    }
}

/// Half-open range in canonical buffer character coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct TextRange {
    /// Inclusive start position.
    pub start: TextPosition,
    /// Exclusive end position.
    pub end: TextPosition,
}

impl TextRange {
    /// Creates a half-open range without reordering its endpoints.
    ///
    /// Callers must supply `start <= end`; passing reversed endpoints will cause later
    /// buffer conversion to clamp or reject the operation rather than selecting backward.
    pub fn new(start: TextPosition, end: TextPosition) -> Self {
        Self { start, end }
    }

    /// Creates an empty range that inserts at `position`.
    pub fn insertion(position: TextPosition) -> Self {
        Self {
            start: position,
            end: position,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
/// Serialized textual operation retained inside an edit transaction.
pub enum TextEdit {
    /// Replaces a half-open range and retains both images for replay and selective revert.
    Replace {
        /// Canonical line and character range at original application time.
        range: TextRange,
        /// Absolute Ropey character index at original application time.
        start_char: usize,
        /// Text removed by the operation.
        old_text: String,
        /// Text inserted by the operation.
        new_text: String,
    },
}

/// Concrete inverse replacement prepared for selective transaction reversion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevertEdit {
    /// Inclusive absolute character index in the current buffer.
    pub start_char: usize,
    /// Exclusive absolute character index in the current buffer.
    pub end_char: usize,
    /// Text that restores the selected transaction's pre-image.
    pub replacement: String,
}

/// One concrete replacement applied while traversing undo history, expressed in
/// the buffer's character coordinates immediately before that replacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppliedTextEdit {
    /// Inclusive absolute character index before replay.
    pub start_char: usize,
    /// Exclusive absolute character index before replay.
    pub end_char: usize,
    /// Unicode scalar length of the inserted text.
    pub new_char_len: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AnchorAffinity {
    Left,
    Right,
}

impl AppliedTextEdit {
    /// Move an old scalar offset through this replacement. Affinity selects
    /// the edge for insertions at the anchor and replacements covering it.
    pub(crate) fn transform(self, index: usize, affinity: AnchorAffinity) -> usize {
        if index < self.start_char {
            index
        } else if index >= self.end_char && index != self.start_char {
            index
                .saturating_sub(self.end_char.saturating_sub(self.start_char))
                .saturating_add(self.new_char_len)
        } else {
            match affinity {
                AnchorAffinity::Left => self.start_char,
                AnchorAffinity::Right => self.start_char.saturating_add(self.new_char_len),
            }
        }
    }
}

/// Cursor and viewport state restored around an undo-tree transaction.
///
/// `x` is an editor grapheme index, unlike [`TextPosition::character`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct CursorSnapshot {
    /// Grapheme index within the cursor line.
    pub x: usize,
    /// Zero-based buffer line.
    pub y: usize,
    /// First buffer line visible in the originating window.
    pub vtop: usize,
}

impl CursorSnapshot {
    /// Creates a cursor snapshot in editor coordinates.
    pub fn new(x: usize, y: usize, vtop: usize) -> Self {
        Self { x, y, vtop }
    }
}

/// A mark in text that an undo step changed, and its place on the other side of that step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SavedMark {
    /// Which mark it is. Setting it again makes it another one.
    pub id: u64,
    pub char_index: usize,
    /// Whether the line that it was in was already gone there, so that it counts for the next.
    pub loses_line: bool,
}

impl SavedMark {
    /// Its place before `edits`, none of which changed the text it is in.
    fn before(mut self, edits: &[TextEdit]) -> Self {
        for edit in edits.iter().rev() {
            let TextEdit::Replace {
                start_char,
                old_text,
                new_text,
                ..
            } = edit;
            let undone = AppliedTextEdit {
                start_char: *start_char,
                end_char: start_char + new_text.chars().count(),
                new_char_len: old_text.chars().count(),
            };
            self.char_index = undone.transform(self.char_index, AnchorAffinity::Left);
        }
        self
    }
}

/// One logical, attributed undo step and its cursor boundary.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EditTransaction {
    /// Stable UUID used by history and selective-revert commands.
    pub id: String,
    /// Best-effort Unix timestamp in milliseconds.
    pub timestamp_ms: u128,
    /// Subsystem that initiated the change.
    pub origin: EditOrigin,
    /// Human-readable action label.
    pub label: String,
    /// Ordered replacements applied by the transaction.
    pub edits: Vec<TextEdit>,
    /// Cursor state before the first replacement.
    pub before_cursor: CursorSnapshot,
    /// Cursor state after the final replacement.
    pub after_cursor: CursorSnapshot,
    /// Where undo puts marks back, or redo once the step is undone. Not kept across a restart.
    #[serde(skip)]
    marks: Vec<SavedMark>,
    before_revision: u64,
    after_revision: u64,
}

impl EditTransaction {
    /// Starts an empty transaction at the current history revision.
    ///
    /// The transaction is not part of history until at least one edit is recorded and
    /// [`UndoHistory::commit_transaction`] succeeds.
    pub fn new(
        label: impl Into<String>,
        before_cursor: CursorSnapshot,
        before_revision: u64,
        origin: EditOrigin,
    ) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            timestamp_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis(),
            origin,
            label: label.into(),
            edits: Vec::new(),
            before_cursor,
            after_cursor: before_cursor,
            marks: Vec::new(),
            before_revision,
            after_revision: before_revision,
        }
    }

    /// Returns whether the transaction contains no effective replacements.
    pub fn is_empty(&self) -> bool {
        self.edits.is_empty()
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct UndoNode {
    transaction: EditTransaction,
    parent: Option<usize>,
    children: Vec<usize>,
}

/// Read-only projection of one node used by undo-tree UI and diagnostics.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct UndoTreeEntry {
    /// Internal node index within the projected tree.
    pub index: usize,
    /// Parent node, or the virtual root when absent.
    pub parent: Option<usize>,
    /// Child node indexes in creation order.
    pub children: Vec<usize>,
    /// Whether this node is the history's current state.
    pub current: bool,
    /// Stable transaction UUID.
    pub transaction_id: String,
    /// Human-readable transaction label.
    pub label: String,
    /// Attributed transaction origin.
    pub origin: EditOrigin,
    /// Best-effort Unix timestamp in milliseconds.
    pub timestamp_ms: u128,
    /// Recorded replacements in application order.
    pub edits: Vec<TextEdit>,
}

pub const DEFAULT_MAX_UNDO_NODES: usize = 10_000;

fn default_max_undo_nodes() -> usize {
    DEFAULT_MAX_UNDO_NODES
}

/// Buffer-local branching transaction history and saved-revision marker.
///
/// Mutation is single-owner through the editor. While a transaction is active,
/// replacements are collected but the current revision does not advance; commit assigns
/// one new revision to the entire logical change.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct UndoHistory {
    nodes: Vec<UndoNode>,
    root_children: Vec<usize>,
    #[serde(default)]
    root_revision: u64,
    current: Option<usize>,
    branch_selection: HashMap<usize, usize>,
    active_transaction: Option<EditTransaction>,
    #[serde(skip)]
    active_insert_end: Option<usize>,
    current_revision: u64,
    saved_revision: u64,
    next_revision: u64,
    #[serde(default = "default_max_undo_nodes")]
    max_nodes: usize,
}

impl Default for UndoHistory {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            root_children: Vec::new(),
            root_revision: 0,
            current: None,
            branch_selection: HashMap::new(),
            active_transaction: None,
            active_insert_end: None,
            current_revision: 0,
            saved_revision: 0,
            next_revision: 1,
            max_nodes: DEFAULT_MAX_UNDO_NODES,
        }
    }
}

impl UndoHistory {
    /// Returns the total number of undo transactions retained in history.
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Returns the configured maximum undo transaction nodes.
    pub fn max_nodes(&self) -> usize {
        self.max_nodes
    }

    /// Sets the maximum undo transaction node capacity.
    pub fn set_max_nodes(&mut self, max: usize) {
        self.max_nodes = max.max(1);
        self.prune_excess_nodes();
    }

    /// Begins a user transaction unless another transaction is already active.
    pub fn begin_transaction(&mut self, label: impl Into<String>, before_cursor: CursorSnapshot) {
        self.begin_transaction_with_origin(label, before_cursor, EditOrigin::User);
    }

    /// Begins an attributed transaction unless another transaction is already active.
    ///
    /// Nested calls intentionally keep the first transaction's label, cursor, and origin.
    /// A caller that assumes this replaces active metadata could misattribute later edits.
    pub fn begin_transaction_with_origin(
        &mut self,
        label: impl Into<String>,
        before_cursor: CursorSnapshot,
        origin: EditOrigin,
    ) {
        if self.active_transaction.is_none() {
            self.active_insert_end = None;
            self.active_transaction = Some(EditTransaction::new(
                label,
                before_cursor,
                self.current_revision,
                origin,
            ));
        }
    }

    #[must_use]
    /// Returns the transaction at the current history node.
    pub fn latest_transaction(&self) -> Option<&EditTransaction> {
        self.current
            .and_then(|index| self.nodes.get(index))
            .map(|node| &node.transaction)
    }

    /// Whether undo would take back this transaction, because nothing was changed after it.
    /// Text that is still being typed counts as a change.
    #[must_use]
    pub(crate) fn is_newest_change(&self, transaction_id: &str) -> bool {
        self.active_transaction
            .as_ref()
            .is_none_or(EditTransaction::is_empty)
            && self
                .latest_transaction()
                .is_some_and(|transaction| transaction.id == transaction_id)
    }

    /// Index, parent and timestamp of every retained node, without copying edits.
    pub fn node_summaries(&self) -> impl Iterator<Item = (usize, Option<usize>, u128)> + '_ {
        self.nodes
            .iter()
            .enumerate()
            .map(|(index, node)| (index, node.parent, node.transaction.timestamp_ms))
    }

    /// Node holding the history's current state.
    #[must_use]
    pub fn current_index(&self) -> Option<usize> {
        self.current
    }

    /// Borrows the retained transaction with this id, without copying any history.
    #[must_use]
    pub fn transaction_by_id(&self, transaction_id: &str) -> Option<&EditTransaction> {
        self.nodes
            .iter()
            .map(|node| &node.transaction)
            .find(|transaction| transaction.id == transaction_id)
    }

    /// How to get to the state after a transaction, or to the oldest one with `None`:
    /// the direction and the number of steps. `None` if it is on another branch.
    #[must_use]
    pub(crate) fn way_to(&self, transaction_id: Option<&str>) -> Option<(HistoryDirection, usize)> {
        let target = match transaction_id {
            Some(id) => Some(
                self.nodes
                    .iter()
                    .position(|node| node.transaction.id == id)?,
            ),
            None => None,
        };
        let steps_up = |from: Option<usize>, to: Option<usize>| {
            std::iter::successors(Some(from), |at| at.map(|index| self.nodes[index].parent))
                .position(|at| at == to)
        };
        steps_up(self.current, target)
            .map(|steps| (HistoryDirection::Undo, steps))
            .or_else(|| steps_up(target, self.current).map(|steps| (HistoryDirection::Redo, steps)))
    }

    /// The transaction that came directly after another one, or after the oldest state with
    /// `None`, on the way to the current state.
    #[must_use]
    pub(crate) fn first_change_since(
        &self,
        transaction_id: Option<&str>,
    ) -> Option<&EditTransaction> {
        let id_of = |index: usize| self.nodes[index].transaction.id.as_str();
        std::iter::successors(self.current, |index| self.nodes[*index].parent)
            .find(|index| self.nodes[*index].parent.map(id_of) == transaction_id)
            .map(|index| &self.nodes[index].transaction)
    }

    /// Borrows one node's transaction.
    #[must_use]
    pub fn node_transaction(&self, index: usize) -> Option<&EditTransaction> {
        self.nodes.get(index).map(|node| &node.transaction)
    }

    /// Projects one node like [`Self::undo_tree`]; `edits` stays empty unless
    /// `with_edits`, since replacement texts can be arbitrarily large.
    #[must_use]
    pub fn undo_tree_entry(&self, index: usize, with_edits: bool) -> Option<UndoTreeEntry> {
        let node = self.nodes.get(index)?;
        Some(UndoTreeEntry {
            index,
            parent: node.parent,
            children: node.children.clone(),
            current: self.current == Some(index),
            transaction_id: node.transaction.id.clone(),
            label: node.transaction.label.clone(),
            origin: node.transaction.origin.clone(),
            timestamp_ms: node.transaction.timestamp_ms,
            edits: if with_edits {
                node.transaction.edits.clone()
            } else {
                Vec::new()
            },
        })
    }

    #[must_use]
    /// Returns a serializable projection of every retained undo branch.
    pub fn undo_tree(&self) -> Vec<UndoTreeEntry> {
        self.nodes
            .iter()
            .enumerate()
            .map(|(index, node)| UndoTreeEntry {
                index,
                parent: node.parent,
                children: node.children.clone(),
                current: self.current == Some(index),
                transaction_id: node.transaction.id.clone(),
                label: node.transaction.label.clone(),
                origin: node.transaction.origin.clone(),
                timestamp_ms: node.transaction.timestamp_ms,
                edits: node.transaction.edits.clone(),
            })
            .collect()
    }

    /// Records one effective replacement in the active transaction.
    ///
    /// Equal old and new text is ignored. Calling this without an active transaction
    /// records nothing, so production mutation must enter through the editor assertion
    /// that guarantees a transaction exists.
    pub fn record_replace(
        &mut self,
        range: TextRange,
        start_char: usize,
        old_text: String,
        new_text: String,
    ) {
        if old_text == new_text {
            return;
        }

        if let Some(transaction) = &mut self.active_transaction {
            let insertion = old_text.is_empty() && range.start == range.end;
            let insertion_end = insertion.then(|| start_char + new_text.chars().count());
            if insertion && self.active_insert_end == Some(start_char) {
                if let Some(TextEdit::Replace {
                    old_text: previous_old,
                    new_text: previous_new,
                    ..
                }) = transaction.edits.last_mut()
                {
                    if previous_old.is_empty() {
                        previous_new.push_str(&new_text);
                        self.active_insert_end = insertion_end;
                        return;
                    }
                }
            }
            self.active_insert_end = insertion_end;
            transaction.edits.push(TextEdit::Replace {
                range,
                start_char,
                old_text,
                new_text,
            });
        }
    }

    /// Remembers `marks` in the text that the last edit of the open transaction replaced.
    pub(crate) fn save_marks(&mut self, marks: Vec<SavedMark>) {
        let Some(transaction) = &mut self.active_transaction else {
            return;
        };
        let Some((_, earlier)) = transaction.edits.split_last() else {
            return;
        };
        for mark in marks {
            if transaction.marks.iter().all(|saved| saved.id != mark.id) {
                transaction.marks.push(mark.before(earlier));
            }
        }
    }

    /// How many marks all steps remember together.
    #[cfg(test)]
    pub(crate) fn saved_marks(&self) -> usize {
        self.nodes
            .iter()
            .map(|node| node.transaction.marks.len())
            .sum()
    }

    /// Exchanges the marks that a transaction remembers when it is undone or redone.
    ///
    /// Takes all marks as they were before that, and whether their text was replaced now. What is
    /// put back on one side is also remembered for the other.
    pub(crate) fn swap_marks(
        &mut self,
        transaction_id: &str,
        marks: impl IntoIterator<Item = (SavedMark, bool)>,
    ) -> Vec<SavedMark> {
        let Some(transaction) = self
            .nodes
            .iter_mut()
            .map(|node| &mut node.transaction)
            .find(|transaction| transaction.id == transaction_id)
        else {
            return Vec::new();
        };
        let saved = std::mem::take(&mut transaction.marks);
        transaction.marks = marks
            .into_iter()
            .filter(|(mark, replaced)| *replaced || saved.iter().any(|other| other.id == mark.id))
            .map(|(mark, _)| mark)
            .collect();
        saved
    }

    /// Commits the active non-empty transaction as a new child of the current node.
    ///
    /// Returns `true` only when history advanced. Empty transactions are discarded and
    /// sibling branches remain available.
    pub fn commit_transaction(&mut self, after_cursor: CursorSnapshot) -> bool {
        self.commit_with_previous_user_edit(after_cursor, None)
    }

    pub(crate) fn commit_with_previous_user_edit(
        &mut self,
        after_cursor: CursorSnapshot,
        previous_id: Option<&str>,
    ) -> bool {
        self.active_insert_end = None;
        let Some(mut transaction) = self.active_transaction.take() else {
            return false;
        };
        if transaction.is_empty() {
            return false;
        }

        transaction.after_cursor = after_cursor;
        transaction.after_revision = self.next_revision;
        self.next_revision += 1;
        self.current_revision = transaction.after_revision;
        // Macro playback can pause between committed actions. Join only the matching
        // user edit at the tip, so a save, undo branch or unrelated edit keeps its boundary.
        if let Some(previous) = self.current.map(|index| &mut self.nodes[index]) {
            if previous_id == Some(previous.transaction.id.as_str())
                && previous.children.is_empty()
                && transaction.origin == EditOrigin::User
                && previous.transaction.origin == EditOrigin::User
                && previous.transaction.after_revision != self.saved_revision
            {
                for mark in transaction.marks {
                    let previous = &mut previous.transaction;
                    if previous.marks.iter().all(|saved| saved.id != mark.id) {
                        previous.marks.push(mark.before(&previous.edits));
                    }
                }
                previous.transaction.edits.append(&mut transaction.edits);
                previous.transaction.after_cursor = transaction.after_cursor;
                previous.transaction.after_revision = transaction.after_revision;
                return true;
            }
        }
        let parent = self.current;
        let index = self.nodes.len();
        self.nodes.push(UndoNode {
            transaction,
            parent,
            children: Vec::new(),
        });
        let children = if let Some(parent) = parent {
            &mut self.nodes[parent].children
        } else {
            &mut self.root_children
        };
        children.push(index);
        self.branch_selection
            .insert(branch_key(parent), children.len() - 1);
        self.current = Some(index);
        self.prune_excess_nodes();
        true
    }

    /// Enforces `max_nodes` by retaining the newest part of the active branch.
    ///
    /// Once history exceeds the cap, alternate branches are discarded and the
    /// retained active path is compacted so every stored index remains valid.
    pub fn prune_excess_nodes(&mut self) {
        if self.nodes.len() <= self.max_nodes {
            return;
        }

        let mut active_path = Vec::new();
        let mut cursor = self.current;
        while let Some(index) = cursor {
            active_path.push(index);
            cursor = self.nodes[index].parent;
        }
        active_path.reverse();

        let retained_start = active_path.len().saturating_sub(self.max_nodes);
        let retained = &active_path[retained_start..];
        let new_root_revision = retained.first().map_or(self.root_revision, |&index| {
            self.nodes[index].transaction.before_revision
        });

        let retained_count = retained.len();
        let mut retained_indices = retained.iter().copied();
        let mut next_retained = retained_indices.next();
        let previous_nodes = std::mem::take(&mut self.nodes);
        let mut nodes = Vec::with_capacity(retained_count);
        for (old_index, mut node) in previous_nodes.into_iter().enumerate() {
            if next_retained != Some(old_index) {
                continue;
            }
            let new_index = nodes.len();
            node.parent = new_index.checked_sub(1);
            node.children.clear();
            if new_index + 1 < retained_count {
                node.children.push(new_index + 1);
            }
            nodes.push(node);
            next_retained = retained_indices.next();
        }

        self.nodes = nodes;
        self.root_revision = new_root_revision;
        self.root_children.clear();
        if !self.nodes.is_empty() {
            self.root_children.push(0);
        }
        self.current = self.nodes.len().checked_sub(1);
        self.branch_selection.clear();
        for parent in 0..self.nodes.len().saturating_sub(1) {
            self.branch_selection.insert(parent, 0);
        }
        if !self.root_children.is_empty() {
            self.branch_selection.insert(branch_key(None), 0);
        }
    }

    /// Drops the active transaction when it contains no replacements.
    pub fn cancel_transaction_if_empty(&mut self) {
        if self
            .active_transaction
            .as_ref()
            .is_some_and(EditTransaction::is_empty)
        {
            self.active_transaction = None;
            self.active_insert_end = None;
        }
    }

    /// Returns whether replacements are currently being collected.
    pub fn is_transaction_active(&self) -> bool {
        self.active_transaction.is_some()
    }

    /// Marks the current history revision as the on-disk saved state.
    pub fn mark_saved(&mut self) {
        self.saved_revision = self.current_revision;
    }

    /// Returns whether the selected history revision differs from the saved revision.
    pub fn is_dirty(&self) -> bool {
        self.current_revision != self.saved_revision
    }

    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        let node_count = self.nodes.len();
        let mut greatest_revision = self.current_revision.max(self.saved_revision);
        let mut transaction_ids = HashSet::with_capacity(node_count);
        let root_revision = self.root_revision;
        if let Some(current) = self.current {
            anyhow::ensure!(
                current < node_count,
                "undo-tree current index {current} is outside {node_count} nodes"
            );
        }

        let mut incoming = vec![0usize; node_count];
        for &root in &self.root_children {
            anyhow::ensure!(
                root < node_count,
                "undo-tree root child index {root} is outside {node_count} nodes"
            );
            anyhow::ensure!(
                self.nodes[root].parent.is_none(),
                "undo-tree root child {root} has a parent"
            );
            anyhow::ensure!(
                self.nodes[root].transaction.before_revision == root_revision,
                "undo-tree root child {root} starts at an inconsistent revision"
            );
            incoming[root] += 1;
            anyhow::ensure!(
                incoming[root] == 1,
                "undo-tree root child {root} is duplicated"
            );
        }

        let mut previous_after_revision = root_revision;
        for (index, node) in self.nodes.iter().enumerate() {
            anyhow::ensure!(
                !node.transaction.id.is_empty(),
                "undo-tree node {index} has an empty transaction id"
            );
            anyhow::ensure!(
                transaction_ids.insert(node.transaction.id.as_str()),
                "undo-tree node {index} has a duplicate transaction id"
            );
            greatest_revision = greatest_revision
                .max(node.transaction.before_revision)
                .max(node.transaction.after_revision);
            anyhow::ensure!(
                node.transaction.after_revision > node.transaction.before_revision,
                "undo-tree node {index} does not advance its revision"
            );
            anyhow::ensure!(
                node.transaction.after_revision > previous_after_revision,
                "undo-tree node {index} reuses or precedes an earlier revision"
            );
            previous_after_revision = node.transaction.after_revision;
            if let Some(parent) = node.parent {
                anyhow::ensure!(
                    parent < index,
                    "undo-tree node {index} has an invalid parent index {parent}"
                );
                anyhow::ensure!(
                    node.transaction.before_revision
                        == self.nodes[parent].transaction.after_revision,
                    "undo-tree node {index} starts at a different revision than parent {parent}"
                );
            }
            for &child in &node.children {
                anyhow::ensure!(
                    child < node_count,
                    "undo-tree node {index} has an out-of-range child index {child}"
                );
                anyhow::ensure!(
                    child > index,
                    "undo-tree node {index} has a cyclic child index {child}"
                );
                anyhow::ensure!(
                    self.nodes[child].parent == Some(index),
                    "undo-tree child {child} does not reference parent {index}"
                );
                incoming[child] += 1;
                anyhow::ensure!(
                    incoming[child] == 1,
                    "undo-tree child {child} is referenced more than once"
                );
            }
            validate_transaction(&node.transaction, index)?;
        }

        for (index, count) in incoming.into_iter().enumerate() {
            anyhow::ensure!(count == 1, "undo-tree node {index} is unreachable");
        }

        for (&parent, &selection) in &self.branch_selection {
            let children = if parent == usize::MAX {
                &self.root_children
            } else {
                anyhow::ensure!(
                    parent < node_count,
                    "undo-tree branch parent index {parent} is outside {node_count} nodes"
                );
                &self.nodes[parent].children
            };
            anyhow::ensure!(
                selection < children.len(),
                "undo-tree branch selection {selection} is outside {} children",
                children.len()
            );
        }

        let selected_revision = self.current.map_or(root_revision, |current| {
            self.nodes[current].transaction.after_revision
        });
        anyhow::ensure!(
            self.current_revision == selected_revision,
            "undo-tree current revision {} does not match the selected node revision {selected_revision}",
            self.current_revision
        );
        anyhow::ensure!(
            self.saved_revision < self.next_revision,
            "undo-tree saved revision {} is not older than next revision {}",
            self.saved_revision,
            self.next_revision
        );

        if let Some(transaction) = &self.active_transaction {
            greatest_revision = greatest_revision
                .max(transaction.before_revision)
                .max(transaction.after_revision);
            anyhow::ensure!(
                transaction.before_revision == self.current_revision
                    && transaction.after_revision == self.current_revision,
                "undo-tree active transaction does not start at the current revision"
            );
            validate_transaction(transaction, node_count)?;
        }
        anyhow::ensure!(
            self.next_revision > greatest_revision && self.next_revision < u64::MAX,
            "undo-tree next revision {} is invalid after revision {greatest_revision}",
            self.next_revision
        );
        Ok(())
    }

    /// Selects the next sibling branch available to a subsequent redo.
    ///
    /// Returns the selected one-based position and sibling count.
    pub fn select_next_branch(&mut self) -> Option<(usize, usize)> {
        self.select_branch(/*delta*/ 1)
    }

    /// Selects the previous sibling branch available to a subsequent redo.
    ///
    /// Returns the selected one-based position and sibling count.
    pub fn select_previous_branch(&mut self) -> Option<(usize, usize)> {
        self.select_branch(/*delta*/ -1)
    }

    pub(crate) fn prepare_checked_revert(
        &self,
        transaction_id: &str,
        matches: impl Fn(usize, usize, &str) -> bool,
    ) -> anyhow::Result<Vec<RevertEdit>> {
        let target = self
            .nodes
            .iter()
            .position(|node| node.transaction.id == transaction_id)
            .ok_or_else(|| anyhow::anyhow!("unknown transaction {transaction_id}"))?;
        let mut descendants = Vec::new();
        let mut cursor = self.current;
        while let Some(index) = cursor {
            if index == target {
                break;
            }
            descendants.push(index);
            cursor = self.nodes[index].parent;
        }
        anyhow::ensure!(
            cursor == Some(target),
            "transaction is not on the current undo branch"
        );
        descendants.reverse();

        let mut hunks = Vec::new();
        for TextEdit::Replace {
            start_char,
            old_text,
            new_text,
            ..
        } in &self.nodes[target].transaction.edits
        {
            add_to_hunks(&mut hunks, *start_char, old_text, new_text);
        }

        let mut revert = Vec::with_capacity(hunks.len());
        for hunk in hunks {
            let (mut start, mut end) = (hunk.start, hunk.end());
            for later in descendants
                .iter()
                .flat_map(|index| &self.nodes[*index].transaction.edits)
            {
                let TextEdit::Replace {
                    start_char: later_start,
                    old_text: later_old,
                    new_text: later_new,
                    ..
                } = later;
                let later_end = later_start + later_old.chars().count();
                anyhow::ensure!(
                    !ranges_overlap(start, end, *later_start, later_end),
                    "transaction post-image was changed by a later edit"
                );
                let replacement_len = later_new.chars().count();
                start = transform_char_index(
                    start,
                    *later_start,
                    later_end,
                    replacement_len,
                    IndexAffinity::Right,
                );
                end = transform_char_index(
                    end,
                    *later_start,
                    later_end,
                    replacement_len,
                    IndexAffinity::Left,
                );
            }
            anyhow::ensure!(
                matches(start, end, &hunk.new),
                "transaction post-image no longer matches the buffer"
            );
            revert.push(RevertEdit {
                start_char: start,
                end_char: end,
                replacement: hunk.old,
            });
        }
        Ok(revert)
    }

    fn select_branch(&mut self, delta: isize) -> Option<(usize, usize)> {
        let child_count = self.children_for(self.current).len();
        if child_count == 0 {
            return None;
        }
        let key = branch_key(self.current);
        let selected = self
            .branch_selection
            .get(&key)
            .copied()
            .unwrap_or(child_count - 1);
        let next = selected
            .saturating_add_signed(delta)
            .min(child_count.saturating_sub(1));
        self.branch_selection.insert(key, next);
        Some((next + 1, child_count))
    }

    /// Return the undo count and forward path to the chronological neighbour.
    /// Node order is commit order even when a new edit forks the history.
    #[cfg(feature = "helix")]
    pub(crate) fn chronological_path(
        &self,
        later: bool,
        steps: usize,
    ) -> (usize, Vec<usize>, bool) {
        let current = self.current.map_or(0, |i| i + 1);
        let requested = if later {
            current.saturating_add(steps)
        } else {
            current.saturating_sub(steps)
        };
        let target = requested.min(self.nodes.len());
        let clamped = if later {
            requested > self.nodes.len()
        } else {
            steps > current
        };
        let mut from = self.current;
        let mut to = target.checked_sub(1);
        let mut undo = 0;
        let mut redo = Vec::new();
        // Every parent precedes every child in the retained node list.
        while from != to {
            if from > to {
                from = self.nodes[from.expect("current branch has a node")].parent;
                undo += 1;
            } else {
                let node = to.expect("target branch has a node");
                redo.push(node);
                to = self.nodes[node].parent;
            }
        }
        redo.reverse();
        (undo, redo, clamped)
    }

    #[cfg(feature = "helix")]
    pub(crate) fn choose_redo_node(&mut self, target: usize) -> bool {
        let Some(index) = self
            .children_for(self.current)
            .iter()
            .position(|&child| child == target)
        else {
            return false;
        };
        self.branch_selection
            .insert(branch_key(self.current), index);
        true
    }

    fn children_for(&self, parent: Option<usize>) -> &[usize] {
        parent.map_or(&self.root_children, |index| &self.nodes[index].children)
    }

    /// Commits the history cursor after the document applies the selected transaction.
    pub(crate) fn replay_with<T>(
        &mut self,
        direction: HistoryDirection,
        apply: impl FnOnce(&EditTransaction) -> T,
    ) -> Option<T> {
        debug_assert!(
            self.active_transaction.is_none(),
            "an open transaction would keep a revision that replay leaves"
        );
        let index = match direction {
            HistoryDirection::Undo => self.current?,
            HistoryDirection::Redo => {
                let children = self.children_for(self.current);
                let selected = self
                    .branch_selection
                    .get(&branch_key(self.current))
                    .copied()
                    .unwrap_or_else(|| children.len().saturating_sub(1));
                *children.get(selected)?
            }
        };
        let node = &self.nodes[index];
        let result = apply(&node.transaction);
        (self.current, self.current_revision) = match direction {
            HistoryDirection::Undo => (node.parent, node.transaction.before_revision),
            HistoryDirection::Redo => (Some(index), node.transaction.after_revision),
        };
        Some(result)
    }
}

fn validate_transaction(transaction: &EditTransaction, node: usize) -> anyhow::Result<()> {
    for (edit_index, edit) in transaction.edits.iter().enumerate() {
        let TextEdit::Replace {
            range,
            start_char,
            old_text,
            new_text,
        } = edit;
        anyhow::ensure!(
            (range.start.line, range.start.character) <= (range.end.line, range.end.character),
            "undo-tree node {node} edit {edit_index} has an inverted range"
        );
        anyhow::ensure!(
            start_char.checked_add(old_text.chars().count()).is_some()
                && start_char.checked_add(new_text.chars().count()).is_some(),
            "undo-tree node {node} edit {edit_index} overflows its character range"
        );
        let mut line = range.start.line;
        let mut character = range.start.character;
        for value in new_text.chars() {
            if value == '\n' {
                line = line.checked_add(1).ok_or_else(|| {
                    anyhow::anyhow!(
                        "undo-tree node {node} edit {edit_index} overflows its line range"
                    )
                })?;
                character = 0;
            } else {
                character = character.checked_add(1).ok_or_else(|| {
                    anyhow::anyhow!(
                        "undo-tree node {node} edit {edit_index} overflows its column range"
                    )
                })?;
            }
        }
    }
    Ok(())
}

fn branch_key(parent: Option<usize>) -> usize {
    parent.unwrap_or(usize::MAX)
}

/// What one transaction changed at one place, all its edits taken together.
struct Hunk {
    start: usize,
    old: String,
    new: String,
}

impl Hunk {
    fn end(&self) -> usize {
        self.start + self.new.chars().count()
    }
}

/// Adds the next edit of a transaction. The hunks stay in the order of the text, also those that
/// only deleted something and now share a position.
fn add_to_hunks(hunks: &mut Vec<Hunk>, start: usize, old: &str, new: &str) {
    let end = start + old.chars().count();
    let touches = |hunk: &Hunk| ranges_overlap(hunk.start, hunk.end(), start, end);
    let first = hunks
        .iter()
        .position(touches)
        .unwrap_or_else(|| hunks.partition_point(|hunk| hunk.end() <= start));
    let count = hunks[first..]
        .iter()
        .take_while(|hunk| touches(hunk))
        .count();
    let touched = hunks.splice(first..first + count, []).collect::<Vec<_>>();

    // Text between the hunks was not changed before, so this edit knows it.
    let unchanged = |from: usize, to: usize| {
        old.chars()
            .skip(from - start)
            .take(to - from)
            .collect::<String>()
    };
    let mut merged = Hunk {
        start: touched.first().map_or(start, |hunk| hunk.start.min(start)),
        old: String::new(),
        new: String::new(),
    };
    let mut position = merged.start;
    for hunk in &touched {
        if position < hunk.start {
            let text = unchanged(position, hunk.start);
            merged.old.push_str(&text);
            merged.new.push_str(&text);
        }
        merged.old.push_str(&hunk.old);
        merged.new.push_str(&hunk.new);
        position = hunk.end();
    }
    if position < end {
        let text = unchanged(position, end);
        merged.old.push_str(&text);
        merged.new.push_str(&text);
    }
    let offset = start - merged.start;
    let tail = merged.new.chars().skip(offset + end - start);
    merged.new = merged
        .new
        .chars()
        .take(offset)
        .chain(new.chars())
        .chain(tail)
        .collect();

    for hunk in &mut hunks[first..] {
        hunk.start = hunk.start + new.chars().count() - (end - start);
    }
    if merged.old != merged.new {
        hunks.insert(first, merged);
    }
}

fn ranges_overlap(
    left_start: usize,
    left_end: usize,
    right_start: usize,
    right_end: usize,
) -> bool {
    match (left_start == left_end, right_start == right_end) {
        (true, true) => left_start == right_start,
        (true, false) => right_start < left_start && left_start < right_end,
        (false, true) => left_start < right_start && right_start < left_end,
        (false, false) => left_start < right_end && right_start < left_end,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IndexAffinity {
    Left,
    Right,
}

fn transform_char_index(
    index: usize,
    edit_start: usize,
    edit_end: usize,
    replacement_len: usize,
    affinity: IndexAffinity,
) -> usize {
    if edit_start == edit_end && index == edit_start {
        return match affinity {
            IndexAffinity::Left => index,
            IndexAffinity::Right => index.saturating_add(replacement_len),
        };
    }
    if index <= edit_start {
        index
    } else if index >= edit_end {
        index
            .saturating_sub(edit_end.saturating_sub(edit_start))
            .saturating_add(replacement_len)
    } else {
        edit_start.saturating_add(replacement_len)
    }
}

#[cfg(test)]
mod tests {
    use super::{add_to_hunks, CursorSnapshot, TextPosition, TextRange, UndoHistory};
    use crate::buffer::Buffer;

    fn commit_insertion(history: &mut UndoHistory, character: usize, text: &str) {
        history.begin_transaction("insert", CursorSnapshot::default());
        history.record_replace(
            TextRange::insertion(TextPosition::new(0, character)),
            character,
            String::new(),
            text.to_string(),
        );
        assert!(history.commit_transaction(CursorSnapshot::default()));
    }

    #[test]
    fn hunks_of_many_edits_take_all_of_them_back() {
        let mut seed = 7_usize;
        let mut random = |below: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345) % (1 << 31);
            (seed >> 8) % below
        };
        for _ in 0..5_000 {
            let original = "añbc終de".chars().collect::<Vec<_>>();
            let (mut text, mut hunks) = (original.clone(), Vec::new());
            for edit in 0..random(7) {
                let start = random(text.len() + 1);
                let end = start + random((text.len() - start).min(3) + 1);
                let new = ["", "1", "23", "é"][random(4)].replace('1', &edit.to_string());
                let old = text.splice(start..end, new.chars()).collect::<String>();
                add_to_hunks(&mut hunks, start, &old, &new);
            }
            assert!(hunks.windows(2).all(|pair| pair[0].end() <= pair[1].start));
            for hunk in hunks.iter().rev() {
                let new = text.splice(hunk.start..hunk.end(), hunk.old.chars());
                assert_eq!(new.collect::<String>(), hunk.new);
            }
            assert_eq!(text, original);
        }
    }

    #[test]
    fn node_accessors_find_transactions_without_projecting_the_tree() {
        let mut history = UndoHistory::default();
        commit_insertion(&mut history, 0, "a");
        commit_insertion(&mut history, 1, "b");
        let second = history.node_transaction(1).unwrap().id.clone();

        assert_eq!(
            history
                .transaction_by_id(&second)
                .map(|transaction| transaction.label.as_str()),
            Some("insert")
        );
        assert!(history.transaction_by_id("missing").is_none());
        assert_eq!(history.current_index(), Some(1));
        let summaries: Vec<_> = history
            .node_summaries()
            .map(|(index, parent, _)| (index, parent))
            .collect();
        assert_eq!(summaries, [(0, None), (1, Some(0))]);
        let entry = history.undo_tree_entry(1, false).unwrap();
        assert!(entry.current && entry.edits.is_empty());
        assert_eq!(history.undo_tree_entry(1, true).unwrap().edits.len(), 1);
    }

    #[test]
    fn validate_rejects_disconnected_undo_revisions() {
        let mut history = UndoHistory::default();
        commit_insertion(&mut history, 0, "a");
        commit_insertion(&mut history, 1, "b");
        history.validate().unwrap();

        let mut invalid_current = history.clone();
        invalid_current.current_revision = 1;
        assert!(invalid_current.validate().is_err());

        let mut invalid_child = history.clone();
        invalid_child.nodes[1].transaction.before_revision = 0;
        assert!(invalid_child.validate().is_err());

        let mut invalid_transaction = history.clone();
        invalid_transaction.nodes[1].transaction.after_revision =
            invalid_transaction.nodes[1].transaction.before_revision;
        assert!(invalid_transaction.validate().is_err());

        let mut invalid_saved = history.clone();
        invalid_saved.saved_revision = invalid_saved.next_revision;
        assert!(invalid_saved.validate().is_err());

        let mut active = history.clone();
        active.begin_transaction("insert", CursorSnapshot::default());
        active.validate().unwrap();
        active.active_transaction.as_mut().unwrap().before_revision = 0;
        assert!(active.validate().is_err());

        let mut active = history;
        active.begin_transaction("insert", CursorSnapshot::default());
        active.active_transaction.as_mut().unwrap().after_revision = 1;
        assert!(active.validate().is_err());
    }

    #[test]
    fn validate_rejects_disconnected_root_revisions() {
        let mut history = UndoHistory::default();
        commit_insertion(&mut history, 0, "a");
        history.current = None;
        history.current_revision = 0;
        commit_insertion(&mut history, 0, "b");
        history.validate().unwrap();

        history.nodes[1].transaction.before_revision = 1;
        assert!(history.validate().is_err());

        history.nodes[1].transaction.before_revision = 0;
        history.nodes[0].transaction.after_revision = 2;
        history.nodes[1].transaction.after_revision = 1;
        history.current_revision = 1;
        assert!(history.validate().is_err());
    }

    #[test]
    fn capacity_compacts_the_newest_active_history() {
        let mut history = UndoHistory::default();
        for (character, text) in ["a", "b", "c", "d", "e"].into_iter().enumerate() {
            commit_insertion(&mut history, character, text);
        }

        history.set_max_nodes(3);

        assert_eq!(history.node_count(), 3);
        assert_eq!(history.root_revision, 2);
        assert_eq!(history.current, Some(2));
        assert_eq!(history.root_children, vec![0]);
        assert_eq!(history.nodes[0].parent, None);
        assert_eq!(history.nodes[0].children, vec![1]);
        assert_eq!(history.nodes[1].parent, Some(0));
        assert_eq!(history.nodes[1].children, vec![2]);
        assert_eq!(history.nodes[2].parent, Some(1));
        assert!(history.nodes[2].children.is_empty());
        history.validate().unwrap();
    }

    #[test]
    fn capacity_is_enforced_as_transactions_are_committed() {
        let mut history = UndoHistory::default();
        history.set_max_nodes(2);

        for (character, text) in ["a", "b", "c", "d"].into_iter().enumerate() {
            commit_insertion(&mut history, character, text);
            assert!(history.node_count() <= 2);
            history.validate().unwrap();
        }

        let revisions = history
            .undo_tree()
            .into_iter()
            .map(|entry| entry.index)
            .collect::<Vec<_>>();
        assert_eq!(revisions, vec![0, 1]);
        assert_eq!(history.root_revision, 2);
    }

    #[test]
    fn compacted_history_round_trips_through_serde() {
        let mut history = UndoHistory::default();
        for (character, text) in ["a", "b", "c"].into_iter().enumerate() {
            commit_insertion(&mut history, character, text);
        }
        history.set_max_nodes(2);

        let encoded = serde_json::to_string(&history).unwrap();
        let decoded: UndoHistory = serde_json::from_str(&encoded).unwrap();

        assert_eq!(decoded.node_count(), 2);
        assert_eq!(decoded.root_revision, 1);
        decoded.validate().unwrap();
    }

    #[test]
    fn capacity_keeps_the_active_branch_undoable_and_redoable() {
        let mut history = UndoHistory::default();
        history.set_max_nodes(3);
        for (character, text) in ["a", "b", "c"].into_iter().enumerate() {
            commit_insertion(&mut history, character, text);
        }
        let mut buffer = Buffer::new(None, "abc".to_string());

        history.undo(&mut buffer).unwrap();
        buffer.replace_range_raw(TextRange::insertion(TextPosition::new(0, 2)), "x");
        commit_insertion(&mut history, 2, "x");

        assert_eq!(history.node_count(), 3);
        assert_eq!(buffer.contents(), "abx");
        history.validate().unwrap();

        history.undo(&mut buffer).unwrap();
        assert_eq!(buffer.contents(), "ab");
        history.redo(&mut buffer).unwrap();
        assert_eq!(buffer.contents(), "abx");
    }
}
