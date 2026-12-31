//! Best-effort persistence for histories, workspace panel layouts, and plugin-owned values.
//!
//! Preferences are convenience state rather than recovery state: malformed or
//! unreadable data loads as an empty store and is reported through the configured
//! logger. File writes are owner-only and refuse unsafe symlink targets on supported
//! platforms. An in-memory store gives tests and embedded callers identical mutation
//! semantics without filesystem effects.

use std::{
    collections::HashMap,
    fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::{
    plugin_contract::PanelSide,
    private_storage::{replace_contents, WorkspaceLock},
    tutorial::TutorialProgress,
    utils::git_checkout_root,
    LOGGER,
};

const COMMAND_HISTORY_LIMIT: usize = 100;
const SEARCH_HISTORY_LIMIT: usize = 100;
const PICKER_HISTORY_LIMIT: usize = 100;

#[derive(Debug, Clone, Copy)]
pub(crate) enum PickerFilterKind {
    Files,
    Content,
}

type MemoryPickerFilters = Arc<Mutex<HashMap<String, Value>>>;

/// A single project's filter values for one picker. Disk slots can be updated
/// independently by different Red processes.
#[derive(Debug)]
pub(crate) enum PickerFilterSlot {
    File(PathBuf),
    Memory {
        key: String,
        entries: MemoryPickerFilters,
    },
}

impl PickerFilterSlot {
    pub(crate) fn load(&self) -> Option<Value> {
        let result = match self {
            Self::File(path) => read_preferences(path)
                .and_then(|text| serde_json::from_str(&text).map(Some).map_err(Into::into)),
            Self::Memory { key, entries } => entries
                .lock()
                .map(|entries| entries.get(key).cloned())
                .map_err(|_| anyhow::anyhow!("picker filter state lock poisoned")),
        };
        match result {
            Ok(value) => value,
            Err(error) => {
                if !error
                    .downcast_ref::<io::Error>()
                    .is_some_and(|error| error.kind() == io::ErrorKind::NotFound)
                {
                    log_if_configured(&format!("failed to load picker filters: {error:#}"));
                }
                None
            }
        }
    }

    pub(crate) fn save(&self, value: Value) {
        let result = match self {
            Self::File(path) => write_picker_filter_slot(path, &value),
            Self::Memory { key, entries } => entries
                .lock()
                .map(|mut entries| {
                    entries.insert(key.clone(), value);
                })
                .map_err(|_| anyhow::anyhow!("picker filter state lock poisoned")),
        };
        if let Err(error) = result {
            log_if_configured(&format!("failed to save picker filters: {error:#}"));
        }
    }
}

fn write_picker_filter_slot(path: &Path, value: &Value) -> anyhow::Result<()> {
    let directory = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("picker filter slot has no parent directory"))?;
    fs::create_dir_all(directory)?;
    anyhow::ensure!(
        fs::symlink_metadata(directory)?.is_dir(),
        "picker filter directory must be a directory"
    );
    match fs::symlink_metadata(path) {
        Ok(metadata) => anyhow::ensure!(metadata.is_file(), "picker filter slot must be a file"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer(&mut temporary, value)?;
    temporary.flush()?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

/// The folders that the user trusts for one agent. Trust in one says nothing about
/// the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrustedFolders {
    NativeCodex,
    Omp,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
/// Serialized convenience state owned by [`PreferencesStore`].
pub struct Preferences {
    #[serde(default)]
    command_history: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    native_codex_workspaces: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    omp_workspaces: Vec<PathBuf>,
    #[serde(default)]
    search_history: Vec<String>,
    #[serde(default)]
    picker_history: HashMap<String, Vec<String>>,
    #[serde(default)]
    plugin_storage: HashMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_seen_version: Option<String>,
    #[serde(default)]
    panel_layouts: HashMap<String, HashMap<String, PanelLayoutPreference>>,
    #[serde(default)]
    copilot_setup_hint_seen: bool,
    /// The guide has once done something for the user.
    #[serde(default)]
    guide_greeted: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    learn_completed_lessons: Vec<String>,
    #[serde(default)]
    welcome_completed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tutorial_progress: Option<TutorialProgress>,
}

impl Preferences {
    /// Applies the changes made since `base` to what the file contains now.
    fn merged_into(&self, base: &Self, mut current: Self) -> Self {
        // Without `..`, a new field cannot be forgotten here.
        let Self {
            command_history,
            native_codex_workspaces,
            omp_workspaces,
            search_history,
            picker_history,
            plugin_storage,
            last_seen_version,
            panel_layouts,
            copilot_setup_hint_seen,
            guide_greeted,
            learn_completed_lessons,
            welcome_completed,
            tutorial_progress,
        } = self;
        merge_history(
            command_history,
            &base.command_history,
            &mut current.command_history,
            COMMAND_HISTORY_LIMIT,
        );
        merge_history(
            search_history,
            &base.search_history,
            &mut current.search_history,
            SEARCH_HISTORY_LIMIT,
        );
        for (key, history) in picker_history {
            let base = base.picker_history.get(key).map_or(&[][..], Vec::as_slice);
            if history != base {
                let current = current.picker_history.entry(key.clone()).or_default();
                merge_history(history, base, current, PICKER_HISTORY_LIMIT);
            }
        }
        for key in base.picker_history.keys() {
            if !picker_history.contains_key(key) {
                current.picker_history.remove(key);
            }
        }
        merge_map(
            plugin_storage,
            &base.plugin_storage,
            &mut current.plugin_storage,
        );
        let none = HashMap::new();
        for workspace in panel_layouts.keys().chain(base.panel_layouts.keys()) {
            let ours = panel_layouts.get(workspace).unwrap_or(&none);
            let base = base.panel_layouts.get(workspace).unwrap_or(&none);
            if ours != base {
                let layouts = current.panel_layouts.entry(workspace.clone()).or_default();
                merge_map(ours, base, layouts);
                if layouts.is_empty() {
                    current.panel_layouts.remove(workspace);
                }
            }
        }
        merge_set(
            native_codex_workspaces,
            &base.native_codex_workspaces,
            &mut current.native_codex_workspaces,
        );
        merge_set(
            omp_workspaces,
            &base.omp_workspaces,
            &mut current.omp_workspaces,
        );
        merge_set(
            learn_completed_lessons,
            &base.learn_completed_lessons,
            &mut current.learn_completed_lessons,
        );
        if *last_seen_version != base.last_seen_version {
            current.last_seen_version.clone_from(last_seen_version);
        }
        if *tutorial_progress != base.tutorial_progress {
            current.tutorial_progress.clone_from(tutorial_progress);
        }
        current.copilot_setup_hint_seen |= *copilot_setup_hint_seen;
        current.guide_greeted |= *guide_greeted;
        current.welcome_completed |= *welcome_completed;
        current
    }
}

/// Appends the entries of `ours` that were added since `base`. A full history
/// drops its oldest entries, so `ours` starts with some end of `base`.
fn merge_history(ours: &[String], base: &[String], current: &mut Vec<String>, limit: usize) {
    let known = (0..=ours.len().min(base.len()))
        .rev()
        .find(|known| base.ends_with(&ours[..*known]))
        .unwrap_or(0);
    for entry in &ours[known..] {
        if current.last() != Some(entry) {
            current.push(entry.clone());
        }
    }
    current.drain(..current.len().saturating_sub(limit));
}

fn merge_map<V: Clone + PartialEq>(
    ours: &HashMap<String, V>,
    base: &HashMap<String, V>,
    current: &mut HashMap<String, V>,
) {
    for (key, value) in ours {
        if base.get(key) != Some(value) {
            current.insert(key.clone(), value.clone());
        }
    }
    for key in base.keys() {
        if !ours.contains_key(key) {
            current.remove(key);
        }
    }
}

fn merge_set<T: Clone + PartialEq>(ours: &[T], base: &[T], current: &mut Vec<T>) {
    for entry in ours {
        if !base.contains(entry) && !current.contains(entry) {
            current.push(entry.clone());
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
/// Workspace-scoped layout chosen for one stable plugin panel.
pub struct PanelLayoutPreference {
    pub side: PanelSide,
    #[serde(default)]
    pub vertical_size: Option<usize>,
    #[serde(default)]
    pub horizontal_size: Option<usize>,
}

impl PanelLayoutPreference {
    /// Returns the preferred size for the axis containing `side`.
    pub fn size_for(self, side: PanelSide) -> Option<usize> {
        if matches!(side, PanelSide::Left | PanelSide::Right) {
            self.vertical_size
        } else {
            self.horizontal_size
        }
    }
}

#[derive(Debug, Clone)]
/// Best-effort preferences persistence with an optional filesystem backing.
pub struct PreferencesStore {
    path: Option<PathBuf>,
    preferences: Preferences,
    /// This window's preferences when it last read or wrote the file. The
    /// difference to `preferences` is what the next save adds to the file.
    saved: Preferences,
    plugin_storage_dirty: bool,
    /// The file existed and could be read when this window started.
    file_loaded: bool,
    memory_picker_filters: MemoryPickerFilters,
}

impl PreferencesStore {
    /// Creates a store whose mutations never touch the filesystem.
    pub fn in_memory() -> Self {
        Self {
            path: None,
            preferences: Preferences::default(),
            saved: Preferences::default(),
            plugin_storage_dirty: false,
            file_loaded: false,
            memory_picker_filters: MemoryPickerFilters::default(),
        }
    }

    /// Exact physical paths only. Trust never flows from a parent to its children.
    pub(crate) fn trusts(&self, folders: TrustedFolders, root: &Path) -> bool {
        match folders {
            TrustedFolders::NativeCodex => &self.preferences.native_codex_workspaces,
            TrustedFolders::Omp => &self.preferences.omp_workspaces,
        }
        .iter()
        .any(|p| p == root)
    }

    pub(crate) fn trust(&mut self, folders: TrustedFolders, root: PathBuf) -> anyhow::Result<()> {
        if !self.trusts(folders, &root) {
            match folders {
                TrustedFolders::NativeCodex => &mut self.preferences.native_codex_workspaces,
                TrustedFolders::Omp => &mut self.preferences.omp_workspaces,
            }
            .push(root);
            self.save()?;
        }
        Ok(())
    }

    /// Whether the store can remember a release across separate editor sessions.
    #[must_use]
    pub fn is_persistent(&self) -> bool {
        self.path.is_some()
    }

    /// Whether a stable, versioned Learn Red lesson has been completed.
    pub(crate) fn learn_lesson_completed(&self, id: &str) -> bool {
        self.preferences
            .learn_completed_lessons
            .iter()
            .any(|lesson| lesson == id)
    }

    /// Records completion without changing any project or editor buffer.
    pub(crate) fn complete_learn_lesson(&mut self, id: &str) -> anyhow::Result<()> {
        if self.learn_lesson_completed(id) {
            return Ok(());
        }
        self.preferences.learn_completed_lessons.push(id.to_owned());
        self.save()
    }

    /// Loads preferences, falling back to empty state on any read or parse error.
    ///
    /// Failures are logged when a logger exists. Legacy plugin state is
    /// imported opportunistically.
    pub fn load(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        let loaded = load_preferences(&path);
        let file_loaded = loaded.is_ok() && path.exists();
        let preferences = loaded.unwrap_or_else(|error| {
            log_if_configured(&format!(
                "failed to load preferences from {}: {error}",
                path.display()
            ));
            Preferences::default()
        });

        let mut store = Self {
            path: Some(path),
            saved: preferences.clone(),
            preferences,
            plugin_storage_dirty: false,
            file_loaded,
            memory_picker_filters: MemoryPickerFilters::default(),
        };
        if let Err(error) = store.import_legacy_plugin_storage() {
            log_if_configured(&format!("failed to import legacy plugin storage: {error}"));
        }
        store
    }

    /// Returns command-line history from oldest to newest.
    pub fn command_history(&self) -> &[String] {
        &self.preferences.command_history
    }

    /// Returns shared forward/backward search history from oldest to newest.
    pub fn search_history(&self) -> &[String] {
        &self.preferences.search_history
    }

    /// Returns history for a picker namespace from oldest to newest.
    pub fn picker_history(&self, key: &str) -> &[String] {
        self.preferences
            .picker_history
            .get(key)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Resolves a filter slot using the checkout for preferences and leaves the
    /// supplied search directory available for the picker to scan as before.
    pub(crate) fn picker_filter_slot(
        &self,
        search_dir: &Path,
        kind: PickerFilterKind,
    ) -> PickerFilterSlot {
        let directory = search_dir
            .canonicalize()
            .unwrap_or_else(|_| search_dir.to_path_buf());
        let project = git_checkout_root(&directory).unwrap_or(&directory);
        let digest = Sha256::digest(project.as_os_str().as_encoded_bytes());
        let kind = match kind {
            PickerFilterKind::Files => "files",
            PickerFilterKind::Content => "content",
        };
        let key = format!("{digest:x}-{kind}.json");
        match &self.path {
            Some(path) => PickerFilterSlot::File(path.with_file_name("picker-filters").join(key)),
            None => PickerFilterSlot::Memory {
                key,
                entries: Arc::clone(&self.memory_picker_filters),
            },
        }
    }

    /// Returns the most recent Red release successfully presented to the user.
    #[must_use]
    pub fn last_seen_version(&self) -> Option<&str> {
        self.preferences.last_seen_version.as_deref()
    }

    /// Records a release only after its announcement has actually been rendered.
    pub fn set_last_seen_version(&mut self, version: &str) -> anyhow::Result<()> {
        if self.last_seen_version() == Some(version) {
            return Ok(());
        }
        self.preferences.last_seen_version = Some(version.to_string());
        self.save()
    }

    /// Whether the optional Copilot setup hint has already been presented.
    #[must_use]
    pub fn copilot_setup_hint_seen(&self) -> bool {
        self.preferences.copilot_setup_hint_seen
    }

    /// Records presentation of the one-time Copilot setup hint.
    pub fn mark_copilot_setup_hint_seen(&mut self) -> anyhow::Result<()> {
        if self.preferences.copilot_setup_hint_seen {
            return Ok(());
        }
        self.preferences.copilot_setup_hint_seen = true;
        self.save()
    }

    /// Returns true only once for `name`, however many windows ask. An empty file
    /// remembers it, because an older Red would drop a new entry in the preferences.
    /// Without a place to remember it, this is never true.
    pub(crate) fn claim_once(&self, name: &str) -> bool {
        let Some(path) = &self.path else {
            return false;
        };
        let create = || {
            path.parent().map_or(Ok(()), fs::create_dir_all)?;
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path.with_file_name(name))
        };
        match create() {
            Ok(_) => true,
            Err(error) => {
                if error.kind() != io::ErrorKind::AlreadyExists {
                    log_if_configured(&format!("could not remember {name}: {error}"));
                }
                false
            }
        }
    }

    /// Notes the first thing the guide did. Returns true only that one time.
    pub(crate) fn greet_from_guide(&mut self) -> bool {
        if self.preferences.guide_greeted {
            return false;
        }
        self.preferences.guide_greeted = true;
        if let Err(error) = self.save() {
            crate::log!("could not note the guide's first use: {error:#}");
        }
        true
    }

    /// Whether the first-run welcome has already received an explicit decision.
    #[must_use]
    pub const fn welcome_completed(&self) -> bool {
        self.preferences.welcome_completed
    }

    /// Persists dismissal or acceptance without requiring a starter config file.
    pub fn complete_welcome(&mut self) -> anyhow::Result<()> {
        if self.preferences.welcome_completed {
            return Ok(());
        }
        self.preferences.welcome_completed = true;
        self.save()
    }

    /// Returns the last explicitly persisted guided-tour position.
    #[must_use]
    pub fn tutorial_progress(&self) -> Option<&TutorialProgress> {
        self.preferences.tutorial_progress.as_ref()
    }

    /// Saves a resumable lesson or completed track without touching editor files.
    pub fn set_tutorial_progress(&mut self, progress: TutorialProgress) -> anyhow::Result<()> {
        if self.preferences.tutorial_progress.as_ref() == Some(&progress) {
            return Ok(());
        }
        self.preferences.tutorial_progress = Some(progress);
        self.save()
    }

    /// Appends a non-empty command unless it duplicates the newest entry.
    ///
    /// History is bounded and a filesystem-backed store saves immediately.
    pub fn record_command(&mut self, command: &str) -> anyhow::Result<()> {
        if self.record_command_deferred(command) {
            self.save()?;
        }
        Ok(())
    }

    /// Records a possible quit command without blocking terminal restoration.
    /// The caller must flush preferences after the command is accepted or rejected.
    pub(crate) fn record_command_deferred(&mut self, command: &str) -> bool {
        if command.trim().is_empty() {
            return false;
        }

        if self
            .preferences
            .command_history
            .last()
            .is_some_and(|last| last == command)
        {
            return false;
        }

        self.preferences.command_history.push(command.to_string());
        let overflow = self
            .preferences
            .command_history
            .len()
            .saturating_sub(COMMAND_HISTORY_LIMIT);
        if overflow > 0 {
            self.preferences.command_history.drain(0..overflow);
        }

        true
    }

    /// Appends a non-empty search pattern unless it duplicates the newest entry.
    ///
    /// Whitespace is meaningful in search patterns. History is bounded and a
    /// filesystem-backed store saves immediately.
    pub fn record_search(&mut self, pattern: &str) -> anyhow::Result<()> {
        let history = &mut self.preferences.search_history;
        if pattern.is_empty() || history.last().is_some_and(|last| last == pattern) {
            return Ok(());
        }

        history.push(pattern.to_string());
        let overflow = history.len().saturating_sub(SEARCH_HISTORY_LIMIT);
        if overflow > 0 {
            history.drain(0..overflow);
        }

        self.save()
    }

    /// Appends a non-empty picker query within a bounded namespace history.
    pub fn record_picker_query(&mut self, key: &str, query: &str) -> anyhow::Result<()> {
        if key.trim().is_empty() || query.trim().is_empty() {
            return Ok(());
        }

        let history = self
            .preferences
            .picker_history
            .entry(key.to_string())
            .or_default();
        if history.last().is_some_and(|last| last == query) {
            return Ok(());
        }

        history.push(query.to_string());
        let overflow = history.len().saturating_sub(PICKER_HISTORY_LIMIT);
        if overflow > 0 {
            history.drain(0..overflow);
        }

        self.save()
    }

    /// Removes and persists one picker history namespace.
    pub fn remove_picker_history(&mut self, key: &str) -> anyhow::Result<()> {
        if self.preferences.picker_history.remove(key).is_none() {
            return Ok(());
        }

        self.save()
    }

    /// Reads the saved layout for one panel in a workspace.
    pub fn panel_layout(&self, workspace: &Path, panel_id: &str) -> Option<&PanelLayoutPreference> {
        self.preferences
            .panel_layouts
            .get(&workspace_key(workspace))?
            .get(panel_id)
    }

    /// Saves one panel layout and immediately persists it.
    pub fn set_panel_layout(
        &mut self,
        workspace: &Path,
        panel_id: &str,
        layout: PanelLayoutPreference,
    ) -> anyhow::Result<()> {
        let workspace = workspace_key(workspace);
        // Even the same layout counts as a change, since another window may have
        // saved a different one.
        if let Some(saved) = self.saved.panel_layouts.get_mut(&workspace) {
            saved.remove(panel_id);
        }
        self.preferences
            .panel_layouts
            .entry(workspace)
            .or_default()
            .insert(panel_id.to_string(), layout);
        self.save()
    }

    /// Removes one saved panel layout from a workspace.
    pub fn remove_panel_layout(
        &mut self,
        workspace: &Path,
        panel_id: &str,
    ) -> anyhow::Result<bool> {
        let workspace = workspace_key(workspace);
        let Some(layouts) = self.preferences.panel_layouts.get_mut(&workspace) else {
            return Ok(false);
        };
        if layouts.remove(panel_id).is_none() {
            return Ok(false);
        }
        if layouts.is_empty() {
            self.preferences.panel_layouts.remove(&workspace);
        }
        self.save()?;
        Ok(true)
    }

    /// Removes every saved panel layout for a workspace.
    pub fn clear_panel_layouts(&mut self, workspace: &Path) -> anyhow::Result<bool> {
        if self
            .preferences
            .panel_layouts
            .remove(&workspace_key(workspace))
            .is_none()
        {
            return Ok(false);
        }
        self.save()?;
        Ok(true)
    }

    /// Reads a plugin-owned preference value.
    pub fn plugin_storage(&self, plugin: &str, key: &str) -> Option<&serde_json::Value> {
        self.preferences
            .plugin_storage
            .get(&plugin_storage_key(plugin, key))
    }

    /// Sets and immediately persists a plugin-owned preference value.
    pub fn set_plugin_storage(
        &mut self,
        plugin: &str,
        key: &str,
        value: serde_json::Value,
    ) -> anyhow::Result<()> {
        let storage_key = plugin_storage_key(plugin, key);
        if !self.plugin_storage_dirty
            && self.preferences.plugin_storage.get(&storage_key) == Some(&value)
        {
            // Another window may have saved something else in the meantime, so
            // this counts as a change when the next save merges the file.
            self.saved.plugin_storage.remove(&storage_key);
            return Ok(());
        }

        self.preferences.plugin_storage.insert(storage_key, value);
        self.plugin_storage_dirty = true;
        self.save_plugin_storage()
    }

    /// Deletes and immediately persists a plugin-owned preference value.
    pub(crate) fn remove_plugin_storage(
        &mut self,
        plugin: &str,
        key: &str,
    ) -> anyhow::Result<bool> {
        let storage_key = plugin_storage_key(plugin, key);
        let value = self.preferences.plugin_storage.remove(&storage_key);
        let removed = value.is_some();
        if !removed && !self.plugin_storage_dirty {
            return Ok(false);
        }
        // The merge only removes what this window knows from the file.
        if let Some(value) = value {
            self.saved.plugin_storage.insert(storage_key, value);
        }
        self.plugin_storage_dirty = true;
        self.save_plugin_storage()?;
        Ok(removed)
    }

    /// Removes all persisted plugin storage entries owned by `plugin` from `path`.
    pub(crate) fn purge_plugin_storage_at(path: &Path, plugin: &str) -> anyhow::Result<usize> {
        if plugin.contains(':') {
            return Ok(0);
        }
        match fs::symlink_metadata(path) {
            Ok(metadata) => anyhow::ensure!(
                metadata.is_file(),
                "preferences path {} is not a regular file",
                path.display()
            ),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error.into()),
        }
        let _lock = WorkspaceLock::acquire(&path.with_file_name(".preferences.lock"))
            .inspect_err(|error| {
                log_if_configured(&format!("could not lock preferences: {error}"));
            })
            .ok();
        let text = match read_preferences(path) {
            Ok(text) => text,
            Err(error)
                if error
                    .downcast_ref::<io::Error>()
                    .is_some_and(|error| error.kind() == io::ErrorKind::NotFound) =>
            {
                return Ok(0);
            }
            Err(error) => return Err(error),
        };
        let mut current: Preferences = serde_json::from_str(&text)?;
        let prefix = format!("{plugin}:");
        let before = current.plugin_storage.len();
        current
            .plugin_storage
            .retain(|key, _| !key.starts_with(&prefix));
        let removed = before - current.plugin_storage.len();
        if removed == 0 {
            return Ok(0);
        }
        let contents = serde_json::to_string_pretty(&current)?;
        write_preferences(path, contents.as_bytes())?;
        Ok(removed)
    }

    /// Flushes deferred preferences and ordered exit-hook values in one write.
    pub(crate) fn flush_plugin_storage(
        &mut self,
        updates: Vec<(String, String, serde_json::Value)>,
    ) -> anyhow::Result<()> {
        for (plugin, key, value) in updates {
            self.preferences
                .plugin_storage
                .insert(plugin_storage_key(&plugin, &key), value);
            self.plugin_storage_dirty = true;
        }
        self.save_plugin_storage()
    }

    /// Returns an opaque copy suitable for co-snapshotting with editor recovery.
    ///
    /// Keys and values are intentionally not interpreted here so data from an
    /// unavailable or newer plugin survives Red upgrades and plugin reinstalls.
    #[must_use]
    pub fn plugin_storage_snapshot(&self) -> HashMap<String, serde_json::Value> {
        self.preferences.plugin_storage.clone()
    }

    /// Whether a plugin's value or deletion still waits for a save that works.
    pub(crate) fn has_unsaved_plugin_storage(&self) -> bool {
        self.plugin_storage_dirty
    }

    /// Restores opaque plugin values without deleting keys written after the snapshot.
    ///
    /// Plugin values are saved at once, so the file is newer than a snapshot. A value that is
    /// only in the snapshot was deleted since, unless the file is lost or the snapshot has
    /// values that could not be saved.
    pub fn merge_plugin_storage_snapshot(
        &mut self,
        snapshot: &HashMap<String, serde_json::Value>,
        unsaved: bool,
    ) -> anyhow::Result<()> {
        if self.file_loaded && !unsaved {
            return Ok(());
        }
        for (key, value) in snapshot {
            if let std::collections::hash_map::Entry::Vacant(entry) =
                self.preferences.plugin_storage.entry(key.clone())
            {
                entry.insert(value.clone());
                self.plugin_storage_dirty = true;
            }
        }
        self.save_plugin_storage()
    }

    fn save_plugin_storage(&mut self) -> anyhow::Result<()> {
        self.save()?;
        self.plugin_storage_dirty = false;
        Ok(())
    }

    /// Persists owner-only JSON for filesystem-backed stores.
    ///
    /// Other windows share the file, so only this window's own changes are
    /// applied to it. In-memory stores treat saving as a successful no-op.
    pub fn save(&mut self) -> anyhow::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };

        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }

        // Some file systems have no locks. Saving still works there, but two
        // windows that save at the same moment can miss each other's changes.
        let _lock = WorkspaceLock::acquire(&path.with_file_name(".preferences.lock"))
            .inspect_err(|error| {
                log_if_configured(&format!("could not lock preferences: {error}"));
            })
            .ok();
        let merged = match read_preferences(path).map(|text| serde_json::from_str(&text)) {
            Ok(Ok(current)) => self.preferences.merged_into(&self.saved, current),
            // Damaged preferences load as empty ones and get replaced.
            Ok(Err(_)) => self.preferences.clone(),
            Err(error)
                if error.downcast_ref::<io::Error>().is_some_and(|error| {
                    matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::InvalidData
                    )
                }) =>
            {
                self.preferences.clone()
            }
            Err(error) => return Err(error),
        };
        let contents = serde_json::to_string_pretty(&merged)?;
        write_preferences(path, contents.as_bytes())?;
        self.saved = self.preferences.clone();
        Ok(())
    }

    fn import_legacy_plugin_storage(&mut self) -> anyhow::Result<()> {
        let Some(preferences_path) = &self.path else {
            return Ok(());
        };
        let Some(config_dir) = preferences_path.parent() else {
            return Ok(());
        };
        let legacy_dir = config_dir.join("state").join("plugins");
        let mut changed = false;
        changed |= self
            .import_legacy_key(
                &legacy_dir.join("session_restore.json"),
                "latest",
                "session_restore",
                "latest",
            )
            .unwrap_or_else(|error| {
                log_if_configured(&format!(
                    "failed to import legacy session_restore storage: {error}"
                ));
                false
            });
        let imported_project_search = self
            .import_legacy_key(
                &legacy_dir.join("project_search.json"),
                "historyByCwd",
                "project_search",
                "history_by_cwd",
            )
            .unwrap_or_else(|error| {
                log_if_configured(&format!(
                    "failed to import legacy project_search storage: {error}"
                ));
                false
            });
        changed |= imported_project_search;
        if !imported_project_search {
            changed |= self
                .import_legacy_key(
                    &legacy_dir.join("project_search.json"),
                    "history_by_cwd",
                    "project_search",
                    "history_by_cwd",
                )
                .unwrap_or_else(|error| {
                    log_if_configured(&format!(
                        "failed to import legacy project_search storage: {error}"
                    ));
                    false
                });
        }
        if changed {
            self.plugin_storage_dirty = true;
            self.save_plugin_storage()?;
        }
        Ok(())
    }

    fn import_legacy_key(
        &mut self,
        path: &Path,
        legacy_key: &str,
        plugin: &str,
        key: &str,
    ) -> anyhow::Result<bool> {
        let storage_key = plugin_storage_key(plugin, key);
        if self.preferences.plugin_storage.contains_key(&storage_key) || !path.exists() {
            return Ok(false);
        }
        let contents = fs::read_to_string(path)?;
        let legacy: serde_json::Value = serde_json::from_str(&contents)?;
        let Some(value) = legacy.get(legacy_key) else {
            return Ok(false);
        };
        self.preferences
            .plugin_storage
            .insert(storage_key, value.clone());
        Ok(true)
    }
}

fn plugin_storage_key(plugin: &str, key: &str) -> String {
    format!("{plugin}:{key}")
}

fn workspace_key(workspace: &Path) -> String {
    workspace.to_string_lossy().into_owned()
}

fn load_preferences(path: &Path) -> anyhow::Result<Preferences> {
    if !path.exists() {
        return Ok(Preferences::default());
    }

    let contents = read_preferences(path)?;
    Ok(serde_json::from_str(&contents)?)
}

#[cfg(unix)]
fn read_preferences(path: &Path) -> anyhow::Result<String> {
    use std::{
        io::Read as _,
        os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _},
    };

    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)?;
    anyhow::ensure!(
        file.metadata()?.is_file(),
        "preferences path {} is not a regular file",
        path.display()
    );
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    let mut contents = String::new();
    file.read_to_string(&mut contents)?;
    Ok(contents)
}

#[cfg(not(unix))]
fn read_preferences(path: &Path) -> anyhow::Result<String> {
    Ok(fs::read_to_string(path)?)
}

/// Replaces the file only once its new contents are complete, so a crash or a
/// full disk leaves the previous preferences in place.
fn write_preferences(path: &Path, contents: &[u8]) -> anyhow::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => anyhow::ensure!(
            metadata.is_file(),
            "preferences path {} is not a regular file",
            path.display()
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(replace_contents(path, contents)?)
}

fn log_if_configured(message: &str) {
    if let Some(Some(logger)) = LOGGER.get() {
        logger.log(message);
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn picker_filters_share_a_checkout_but_keep_other_records_independent() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let nested = project.join("src");
        let linked = temp.path().join("linked");
        let outside = temp.path().join("outside");
        fs::create_dir_all(project.join(".git")).unwrap();
        fs::create_dir(&nested).unwrap();
        fs::create_dir(&linked).unwrap();
        fs::write(
            linked.join(".git"),
            "gitdir: ../project/.git/worktrees/linked",
        )
        .unwrap();
        fs::create_dir(&outside).unwrap();
        let config = temp.path().join("config/preferences.json");
        let first = PreferencesStore::load(&config);
        let second = PreferencesStore::load(&config);

        let content_filters = serde_json::json!({ "ignored": true, "regex": false });
        let file_filters = serde_json::json!({ "hidden": true, "ignored": true });
        first
            .picker_filter_slot(&nested, PickerFilterKind::Content)
            .save(content_filters.clone());
        second
            .picker_filter_slot(&project, PickerFilterKind::Files)
            .save(file_filters.clone());
        let reopened = PreferencesStore::load(&config);
        let content_at_root = reopened.picker_filter_slot(&project, PickerFilterKind::Content);
        assert_eq!(content_at_root.load(), Some(content_filters));
        assert_eq!(
            reopened
                .picker_filter_slot(&nested, PickerFilterKind::Files)
                .load(),
            Some(file_filters.clone())
        );

        let linked_content = second.picker_filter_slot(&linked, PickerFilterKind::Content);
        assert_eq!(linked_content.load(), None);
        let linked_filters = serde_json::json!({ "follow": true });
        linked_content.save(linked_filters.clone());
        assert_eq!(
            reopened
                .picker_filter_slot(&outside, PickerFilterKind::Content)
                .load(),
            None
        );

        let defaults = serde_json::json!({
            "hidden": false, "ignored": false, "follow": false, "regex": true
        });
        second
            .picker_filter_slot(&nested, PickerFilterKind::Content)
            .save(defaults.clone());
        assert_eq!(content_at_root.load(), Some(defaults));
        assert_eq!(linked_content.load(), Some(linked_filters));
        assert_eq!(
            reopened
                .picker_filter_slot(&project, PickerFilterKind::Files)
                .load(),
            Some(file_filters)
        );
    }

    fn unique_temp_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("red-{name}-{}", uuid::Uuid::new_v4()))
    }

    #[test]
    fn missing_file_loads_empty_preferences() {
        let path = unique_temp_dir("missing-preferences").join("preferences.json");

        let store = PreferencesStore::load(path);

        assert!(store.command_history().is_empty());
        assert!(store.search_history().is_empty());
        assert_eq!(store.last_seen_version(), None);
        assert!(!store.welcome_completed());
        assert!(store.tutorial_progress().is_none());
    }

    #[test]
    fn seen_release_version_survives_a_preferences_reload() {
        let dir = unique_temp_dir("release-preferences");
        let path = dir.join("preferences.json");
        let mut store = PreferencesStore::load(&path);

        store.set_last_seen_version("0.5.0").unwrap();

        let reloaded = PreferencesStore::load(&path);
        assert_eq!(reloaded.last_seen_version(), Some("0.5.0"));
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn welcome_decision_and_tutorial_progress_survive_reload() {
        let dir = unique_temp_dir("welcome-progress");
        let path = dir.join("preferences.json");
        let mut store = PreferencesStore::load(&path);
        let mut progress = TutorialProgress::new(crate::tutorial::TutorialTrack::Quick);
        progress.lesson_index = 1;
        progress.phase = 1;

        store.complete_welcome().unwrap();
        store.set_tutorial_progress(progress.clone()).unwrap();

        let reloaded = PreferencesStore::load(&path);
        assert!(reloaded.welcome_completed());
        assert_eq!(reloaded.tutorial_progress(), Some(&progress));
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn copilot_setup_hint_is_unseen_by_default_and_survives_reload() {
        let dir = unique_temp_dir("copilot-hint-preferences");
        let path = dir.join("preferences.json");
        let mut store = PreferencesStore::load(&path);

        assert!(!store.copilot_setup_hint_seen());
        store.mark_copilot_setup_hint_seen().unwrap();

        let reloaded = PreferencesStore::load(&path);
        assert!(reloaded.copilot_setup_hint_seen());
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn older_preferences_without_a_seen_release_remain_compatible() {
        let dir = unique_temp_dir("legacy-release-preferences");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("preferences.json");
        fs::write(&path, r#"{"command_history":["write"]}"#).unwrap();

        let store = PreferencesStore::load(&path);

        assert_eq!(store.command_history(), ["write"]);
        assert!(store.search_history().is_empty());
        assert_eq!(store.last_seen_version(), None);
        assert!(!store.welcome_completed());
        assert!(store.tutorial_progress().is_none());
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn saving_creates_preferences_file() {
        let dir = unique_temp_dir("preferences-save");
        let path = dir.join("preferences.json");
        let mut store = PreferencesStore::load(&path);

        store.record_command("write").unwrap();

        let contents = fs::read_to_string(&path).unwrap();
        assert!(contents.contains("write"));
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn saved_command_history_reloads_in_order() {
        let dir = unique_temp_dir("preferences-reload");
        let path = dir.join("preferences.json");
        let mut store = PreferencesStore::load(&path);
        store.record_command("write").unwrap();
        store.record_command("quit").unwrap();

        let store = PreferencesStore::load(&path);

        assert_eq!(store.command_history(), ["write", "quit"]);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn saved_picker_history_reloads_by_key() {
        let dir = unique_temp_dir("preferences-picker-reload");
        let path = dir.join("preferences.json");
        let mut store = PreferencesStore::load(&path);
        store.record_picker_query("find_files", "src").unwrap();
        store.record_picker_query("buffers", "main").unwrap();

        let store = PreferencesStore::load(&path);

        assert_eq!(store.picker_history("find_files"), ["src"]);
        assert_eq!(store.picker_history("buffers"), ["main"]);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn removed_picker_history_does_not_reload_or_clear_other_keys() {
        let dir = unique_temp_dir("preferences-picker-remove");
        let path = dir.join("preferences.json");
        let mut store = PreferencesStore::load(&path);
        store
            .record_picker_query("picker:802", "legacy agent prompt")
            .unwrap();
        store.record_picker_query("find_files", "src").unwrap();

        store.remove_picker_history("picker:802").unwrap();
        let store = PreferencesStore::load(&path);

        assert!(store.picker_history("picker:802").is_empty());
        assert_eq!(store.picker_history("find_files"), ["src"]);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn load_imports_legacy_session_and_project_search_storage() {
        let dir = unique_temp_dir("legacy-plugin-storage");
        let legacy_dir = dir.join("state").join("plugins");
        fs::create_dir_all(&legacy_dir).unwrap();
        fs::write(
            legacy_dir.join("session_restore.json"),
            r#"{"latest":{"version":1,"cwd":"/repo"}}"#,
        )
        .unwrap();
        fs::write(
            legacy_dir.join("project_search.json"),
            r#"{"historyByCwd":{"/repo":["needle"]}}"#,
        )
        .unwrap();

        let store = PreferencesStore::load(dir.join("preferences.json"));

        assert_eq!(
            store.plugin_storage("session_restore", "latest").unwrap()["cwd"],
            "/repo"
        );
        assert_eq!(
            store
                .plugin_storage("project_search", "history_by_cwd")
                .unwrap()["/repo"][0],
            "needle"
        );
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn load_keeps_existing_plugin_storage_over_legacy_values() {
        let dir = unique_temp_dir("legacy-plugin-storage-precedence");
        let legacy_dir = dir.join("state").join("plugins");
        fs::create_dir_all(&legacy_dir).unwrap();
        fs::write(
            legacy_dir.join("session_restore.json"),
            r#"{"latest":{"cwd":"/legacy"}}"#,
        )
        .unwrap();
        fs::write(
            dir.join("preferences.json"),
            r#"{"plugin_storage":{"session_restore:latest":{"cwd":"/current"}}}"#,
        )
        .unwrap();

        let store = PreferencesStore::load(dir.join("preferences.json"));

        assert_eq!(
            store.plugin_storage("session_restore", "latest").unwrap()["cwd"],
            "/current"
        );
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn consecutive_duplicate_commands_are_not_repeated() {
        let mut store = PreferencesStore::in_memory();

        store.record_command("write").unwrap();
        store.record_command("write").unwrap();
        store.record_command("quit").unwrap();

        assert_eq!(store.command_history(), ["write", "quit"]);
    }

    #[test]
    fn search_history_preserves_whitespace_and_skips_empty_or_consecutive_duplicates() {
        let mut store = PreferencesStore::in_memory();

        for pattern in ["", "alpha", "alpha", "   ", "   ", "alpha"] {
            store.record_search(pattern).unwrap();
        }

        assert_eq!(store.search_history(), ["alpha", "   ", "alpha"]);
        assert!(store.command_history().is_empty());
    }

    #[test]
    fn search_history_reloads_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        let mut store = PreferencesStore::load(&path);
        store.record_command("write").unwrap();
        store.record_search("alpha").unwrap();
        store.record_search(" beta ").unwrap();

        let reloaded = PreferencesStore::load(&path);

        assert_eq!(reloaded.search_history(), ["alpha", " beta "]);
        assert_eq!(reloaded.command_history(), ["write"]);
    }

    #[test]
    fn search_history_is_capped_at_limit() {
        let mut store = PreferencesStore::in_memory();
        for index in 0..(SEARCH_HISTORY_LIMIT + 5) {
            store.record_search(&format!("pattern-{index}")).unwrap();
        }

        assert_eq!(store.search_history().len(), SEARCH_HISTORY_LIMIT);
        assert_eq!(store.search_history().first().unwrap(), "pattern-5");
        assert_eq!(store.search_history().last().unwrap(), "pattern-104");
    }

    #[test]
    fn consecutive_duplicate_picker_queries_are_not_repeated() {
        let mut store = PreferencesStore::in_memory();

        store.record_picker_query("find_files", "src").unwrap();
        store.record_picker_query("find_files", "src").unwrap();
        store.record_picker_query("find_files", "test").unwrap();

        assert_eq!(store.picker_history("find_files"), ["src", "test"]);
    }

    #[test]
    fn command_history_is_capped_at_limit() {
        let mut store = PreferencesStore::in_memory();

        for i in 0..(COMMAND_HISTORY_LIMIT + 5) {
            store.record_command(&format!("cmd-{i}")).unwrap();
        }

        assert_eq!(store.command_history().len(), COMMAND_HISTORY_LIMIT);
        assert_eq!(store.command_history().first().unwrap(), "cmd-5");
    }

    #[test]
    fn picker_history_is_capped_at_limit() {
        let mut store = PreferencesStore::in_memory();

        for i in 0..(PICKER_HISTORY_LIMIT + 5) {
            store
                .record_picker_query("find_files", &format!("query-{i}"))
                .unwrap();
        }

        assert_eq!(
            store.picker_history("find_files").len(),
            PICKER_HISTORY_LIMIT
        );
        assert_eq!(
            store.picker_history("find_files").first().unwrap(),
            "query-5"
        );
    }

    #[test]
    fn malformed_preferences_load_empty_preferences() {
        let dir = unique_temp_dir("preferences-malformed");
        let path = dir.join("preferences.json");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&path, "not json").unwrap();

        let store = PreferencesStore::load(&path);

        assert!(store.command_history().is_empty());
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn plugin_storage_persists_by_plugin_and_key() {
        let dir = unique_temp_dir("plugin-storage");
        let path = dir.join("preferences.json");
        let mut store = PreferencesStore::load(&path);
        store
            .set_plugin_storage("project_search", "history", serde_json::json!(["needle"]))
            .unwrap();
        store
            .set_plugin_storage("other", "history", serde_json::json!(["other"]))
            .unwrap();

        let store = PreferencesStore::load(&path);

        assert_eq!(
            store.plugin_storage("project_search", "history"),
            Some(&serde_json::json!(["needle"]))
        );
        assert_eq!(
            store.plugin_storage("other", "history"),
            Some(&serde_json::json!(["other"]))
        );
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_snapshot_does_not_bring_back_deleted_plugin_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        let mut store = PreferencesStore::load(&path);
        store
            .set_plugin_storage("notes", "text", serde_json::json!("secret"))
            .unwrap();
        let snapshot = store.plugin_storage_snapshot();
        store.remove_plugin_storage("notes", "text").unwrap();

        let restore = |unsaved| {
            let mut store = PreferencesStore::load(&path);
            store
                .merge_plugin_storage_snapshot(&snapshot, unsaved)
                .unwrap();
            store.plugin_storage("notes", "text").is_some()
        };
        assert!(!restore(false));
        // A value that never reached the file is only in the snapshot.
        assert!(restore(true));
        // So is every value when the file itself is lost or damaged.
        fs::remove_file(&path).unwrap();
        assert!(restore(false));
        fs::write(&path, "{").unwrap();
        assert!(restore(false));
    }

    #[test]
    fn unchanged_plugin_storage_does_not_rewrite_persisted_preferences() {
        let dir = unique_temp_dir("unchanged-plugin-storage");
        let path = dir.join("preferences.json");
        let mut store = PreferencesStore::load(&path);
        let value = serde_json::json!({"transcript": "private response"});
        store
            .set_plugin_storage("agent", "conversation", value.clone())
            .unwrap();
        let modified = fs::metadata(&path).unwrap().modified().unwrap();

        store
            .set_plugin_storage("agent", "conversation", value)
            .unwrap();

        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
        assert!(!store.plugin_storage_dirty);
        fs::remove_dir_all(dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn failed_plugin_storage_write_retries_an_unchanged_value() {
        let dir = unique_temp_dir("retry-plugin-storage");
        let path = dir.join("preferences.json");
        let outside = dir.join("outside.json");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&outside, "outside secret").unwrap();
        std::os::unix::fs::symlink(&outside, &path).unwrap();
        let mut store = PreferencesStore::load(&path);
        let value = serde_json::json!("private response");

        assert!(store
            .set_plugin_storage("agent", "conversation", value.clone())
            .is_err());
        assert!(store.plugin_storage_dirty);
        assert_eq!(fs::read_to_string(&outside).unwrap(), "outside secret");

        fs::remove_file(&path).unwrap();
        store
            .set_plugin_storage("agent", "conversation", value.clone())
            .unwrap();

        assert!(!store.plugin_storage_dirty);
        assert_eq!(
            PreferencesStore::load(&path).plugin_storage("agent", "conversation"),
            Some(&value)
        );
        fs::remove_dir_all(dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn failed_batched_plugin_storage_write_retries_an_unchanged_value() {
        let dir = unique_temp_dir("retry-batched-plugin-storage");
        let path = dir.join("preferences.json");
        let outside = dir.join("outside.json");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&outside, "outside secret").unwrap();
        std::os::unix::fs::symlink(&outside, &path).unwrap();
        let mut store = PreferencesStore::load(&path);
        let value = serde_json::json!("private response");

        assert!(store
            .flush_plugin_storage(vec![(
                "agent".to_string(),
                "conversation".to_string(),
                value.clone(),
            )])
            .is_err());
        assert!(store.plugin_storage_dirty);
        assert_eq!(fs::read_to_string(&outside).unwrap(), "outside secret");

        fs::remove_file(&path).unwrap();
        store
            .set_plugin_storage("agent", "conversation", value.clone())
            .unwrap();

        assert!(!store.plugin_storage_dirty);
        assert_eq!(
            PreferencesStore::load(&path).plugin_storage("agent", "conversation"),
            Some(&value)
        );
        fs::remove_dir_all(dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn failed_merged_plugin_storage_write_retries_an_unchanged_value() {
        let dir = unique_temp_dir("retry-merged-plugin-storage");
        let path = dir.join("preferences.json");
        let outside = dir.join("outside.json");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&outside, "outside secret").unwrap();
        std::os::unix::fs::symlink(&outside, &path).unwrap();
        let mut store = PreferencesStore::load(&path);
        let value = serde_json::json!("private response");
        let snapshot = HashMap::from([("agent:conversation".to_string(), value.clone())]);

        assert!(store
            .merge_plugin_storage_snapshot(&snapshot, false)
            .is_err());
        assert!(store.plugin_storage_dirty);
        assert_eq!(fs::read_to_string(&outside).unwrap(), "outside secret");

        fs::remove_file(&path).unwrap();
        store
            .set_plugin_storage("agent", "conversation", value.clone())
            .unwrap();

        assert!(!store.plugin_storage_dirty);
        assert_eq!(
            PreferencesStore::load(&path).plugin_storage("agent", "conversation"),
            Some(&value)
        );
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn plugin_storage_batch_preserves_order_and_unrelated_values() {
        let dir = unique_temp_dir("plugin-storage-batch");
        let path = dir.join("preferences.json");
        let mut store = PreferencesStore::load(&path);
        assert!(store.record_command_deferred("q"));
        assert!(!store.record_command_deferred("q"));
        assert!(!store.record_command_deferred("  "));
        assert!(!path.exists());
        store.flush_plugin_storage(Vec::new()).unwrap();
        assert_eq!(PreferencesStore::load(&path).command_history(), ["q"]);
        store
            .set_plugin_storage("other", "keep", serde_json::json!(1))
            .unwrap();
        store
            .flush_plugin_storage(vec![
                ("test".into(), "key".into(), serde_json::json!(2)),
                ("test".into(), "key".into(), serde_json::json!(3)),
                ("test".into(), "second".into(), serde_json::json!(4)),
            ])
            .unwrap();
        let reloaded = PreferencesStore::load(&path);
        assert_eq!(
            reloaded.plugin_storage("other", "keep"),
            Some(&serde_json::json!(1))
        );
        assert_eq!(
            reloaded.plugin_storage("test", "key"),
            Some(&serde_json::json!(3))
        );
        assert_eq!(
            reloaded.plugin_storage("test", "second"),
            Some(&serde_json::json!(4))
        );
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn panel_layouts_persist_by_workspace_and_panel() {
        let dir = unique_temp_dir("panel-layouts");
        let path = dir.join("preferences.json");
        let first_workspace = Path::new("/repo/first");
        let second_workspace = Path::new("/repo/second");
        let mut store = PreferencesStore::load(&path);
        let first_layout = PanelLayoutPreference {
            side: PanelSide::Right,
            vertical_size: Some(48),
            horizontal_size: Some(9),
        };
        let second_layout = PanelLayoutPreference {
            side: PanelSide::Bottom,
            vertical_size: Some(30),
            horizontal_size: Some(12),
        };

        store
            .set_panel_layout(first_workspace, "agent-conversation", first_layout)
            .unwrap();
        store
            .set_panel_layout(second_workspace, "agent-conversation", second_layout)
            .unwrap();

        let store = PreferencesStore::load(&path);
        assert_eq!(
            store.panel_layout(first_workspace, "agent-conversation"),
            Some(&first_layout)
        );
        assert_eq!(
            store.panel_layout(second_workspace, "agent-conversation"),
            Some(&second_layout)
        );
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn clearing_panel_layouts_only_affects_the_selected_workspace() {
        let first_workspace = Path::new("/repo/first");
        let second_workspace = Path::new("/repo/second");
        let layout = PanelLayoutPreference {
            side: PanelSide::Left,
            vertical_size: Some(32),
            horizontal_size: None,
        };
        let mut store = PreferencesStore::in_memory();
        store
            .set_panel_layout(first_workspace, "tree", layout)
            .unwrap();
        store
            .set_panel_layout(second_workspace, "tree", layout)
            .unwrap();

        assert!(store.clear_panel_layouts(first_workspace).unwrap());

        assert_eq!(store.panel_layout(first_workspace, "tree"), None);
        assert_eq!(store.panel_layout(second_workspace, "tree"), Some(&layout));
    }

    #[cfg(unix)]
    #[test]
    fn saving_agent_transcript_creates_owner_only_preferences() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = unique_temp_dir("private-agent-transcript");
        let path = dir.join("preferences.json");
        let mut store = PreferencesStore::load(&path);

        store
            .set_plugin_storage(
                "agent",
                "transcript",
                serde_json::json!("You: private prompt\nAgent: private response\n"),
            )
            .unwrap();

        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(fs::read_to_string(&path)
            .unwrap()
            .contains("private response"));
        fs::remove_dir_all(dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn loading_existing_preferences_removes_group_and_world_access() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = unique_temp_dir("private-existing-preferences");
        let path = dir.join("preferences.json");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            &path,
            r#"{"plugin_storage":{"agent:transcript":"private transcript"}}"#,
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();

        let store = PreferencesStore::load(&path);

        assert_eq!(
            store.plugin_storage("agent", "transcript"),
            Some(&serde_json::json!("private transcript"))
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::remove_dir_all(dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn saving_never_empties_the_previous_file() {
        use std::os::unix::fs::MetadataExt as _;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        let mut store = PreferencesStore::load(&path);
        store.record_command("first").unwrap();
        let previous = fs::File::open(&path).unwrap();
        let contents = fs::read_to_string(&path).unwrap();

        store.record_command("second").unwrap();

        // A write in place would have to empty this file first.
        assert_ne!(
            previous.metadata().unwrap().ino(),
            fs::metadata(&path).unwrap().ino()
        );
        assert_eq!(io::read_to_string(previous).unwrap(), contents);
        assert_eq!(
            PreferencesStore::load(&path).command_history(),
            ["first", "second"]
        );
    }

    #[test]
    fn a_value_that_is_set_again_replaces_another_windows_value() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        let workspace = Path::new("/workspace");
        let layout = |size| PanelLayoutPreference {
            side: PanelSide::Left,
            vertical_size: Some(size),
            horizontal_size: None,
        };
        let one = serde_json::json!(1);
        let mut first = PreferencesStore::load(&path);
        let mut second = PreferencesStore::load(&path);
        for (window, number) in [(&mut first, 1), (&mut second, 2)] {
            window
                .set_plugin_storage("notes", "number", serde_json::json!(number))
                .unwrap();
            window
                .set_panel_layout(workspace, "git", layout(number))
                .unwrap();
        }

        first
            .set_plugin_storage("notes", "number", one.clone())
            .unwrap();
        first.set_panel_layout(workspace, "git", layout(1)).unwrap();
        let file = PreferencesStore::load(&path);
        assert_eq!(file.plugin_storage("notes", "number"), Some(&one));
        assert_eq!(file.panel_layout(workspace, "git"), Some(&layout(1)));

        // Setting it again doesn't get in the way of removing it.
        first.set_plugin_storage("notes", "number", one).unwrap();
        first.remove_plugin_storage("notes", "number").unwrap();
        let file = PreferencesStore::load(&path);
        assert_eq!(file.plugin_storage("notes", "number"), None);
    }

    #[test]
    fn preferences_that_are_not_text_get_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        fs::write(&path, b"{\"search_history\": [\"\xff\"]}").unwrap();
        let mut store = PreferencesStore::load(&path);
        store.record_search("one").unwrap();
        assert_eq!(PreferencesStore::load(&path).search_history(), ["one"]);
    }

    #[test]
    fn two_windows_keep_each_others_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        let workspace = Path::new("/workspace");
        let layout = PanelLayoutPreference {
            side: PanelSide::Left,
            vertical_size: Some(30),
            horizontal_size: None,
        };
        let mut setup = PreferencesStore::load(&path);
        setup.record_search("zero").unwrap();
        setup
            .set_plugin_storage("notes", "removed", serde_json::json!(0))
            .unwrap();
        setup.set_panel_layout(workspace, "git", layout).unwrap();

        let mut first = PreferencesStore::load(&path);
        let mut second = PreferencesStore::load(&path);
        first.record_search("one").unwrap();
        second.record_search("two").unwrap();
        second
            .set_plugin_storage("notes", "second", serde_json::json!(2))
            .unwrap();
        second.remove_plugin_storage("notes", "removed").unwrap();
        second.set_panel_layout(workspace, "tree", layout).unwrap();
        second
            .trust(TrustedFolders::NativeCodex, "/workspace".into())
            .unwrap();
        second.set_last_seen_version("9.9.9").unwrap();
        second.record_picker_query("files", "src").unwrap();
        first
            .set_plugin_storage("notes", "first", serde_json::json!(1))
            .unwrap();
        first.remove_panel_layout(workspace, "git").unwrap();
        first.record_picker_query("files", "tests").unwrap();
        first.record_search("three").unwrap();

        let saved = PreferencesStore::load(&path);
        assert_eq!(saved.search_history(), ["zero", "one", "two", "three"]);
        assert_eq!(saved.picker_history("files"), ["src", "tests"]);
        assert_eq!(
            saved.plugin_storage("notes", "first"),
            Some(&serde_json::json!(1))
        );
        assert_eq!(
            saved.plugin_storage("notes", "second"),
            Some(&serde_json::json!(2))
        );
        assert_eq!(saved.plugin_storage("notes", "removed"), None);
        assert_eq!(saved.panel_layout(workspace, "tree"), Some(&layout));
        assert_eq!(saved.panel_layout(workspace, "git"), None);
        assert!(saved.trusts(TrustedFolders::NativeCodex, workspace));
        assert_eq!(saved.last_seen_version(), Some("9.9.9"));
        // A window keeps showing its own history.
        assert_eq!(first.search_history(), ["zero", "one", "three"]);
    }

    #[test]
    fn concurrent_saves_lose_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        std::thread::scope(|scope| {
            for window in 0..4 {
                let path = &path;
                scope.spawn(move || {
                    let mut store = PreferencesStore::load(path);
                    for value in 0..10 {
                        store
                            .set_plugin_storage(
                                &format!("window-{window}"),
                                &value.to_string(),
                                value.into(),
                            )
                            .unwrap();
                    }
                });
            }
        });
        assert_eq!(
            PreferencesStore::load(&path)
                .plugin_storage_snapshot()
                .len(),
            40
        );
    }

    #[cfg(unix)]
    #[test]
    fn saving_preferences_refuses_to_follow_a_symlink() {
        let dir = unique_temp_dir("private-preferences-symlink");
        let path = dir.join("preferences.json");
        let outside = dir.join("outside.json");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&outside, "outside secret").unwrap();
        std::os::unix::fs::symlink(&outside, &path).unwrap();
        let mut store = PreferencesStore::load(&path);

        assert!(store
            .set_plugin_storage("agent", "transcript", serde_json::json!("must not write"))
            .is_err());
        assert_eq!(fs::read_to_string(&outside).unwrap(), "outside secret");
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn purge_plugin_storage_removes_only_target_plugin_and_handles_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");

        assert_eq!(
            PreferencesStore::purge_plugin_storage_at(&path, "alpha-status").unwrap(),
            0
        );
        assert!(!path.exists());

        let mut store = PreferencesStore::load(&path);
        store.record_search("needle").unwrap();
        store
            .set_plugin_storage("alpha-status", "count", serde_json::json!(31))
            .unwrap();
        store
            .set_plugin_storage("alpha-status", "workspace:count", serde_json::json!(31))
            .unwrap();
        store
            .set_plugin_storage("alpha-status-extra", "count", serde_json::json!(99))
            .unwrap();
        store
            .set_plugin_storage("other-plugin", "count", serde_json::json!(72))
            .unwrap();

        assert_eq!(
            PreferencesStore::purge_plugin_storage_at(&path, "missing").unwrap(),
            0
        );
        assert_eq!(
            PreferencesStore::purge_plugin_storage_at(&path, "alpha-status").unwrap(),
            2
        );

        let reloaded = PreferencesStore::load(&path);
        assert_eq!(reloaded.plugin_storage("alpha-status", "count"), None);
        assert_eq!(
            reloaded.plugin_storage("alpha-status", "workspace:count"),
            None
        );
        assert_eq!(
            reloaded.plugin_storage("alpha-status-extra", "count"),
            Some(&serde_json::json!(99))
        );
        assert_eq!(
            reloaded.plugin_storage("other-plugin", "count"),
            Some(&serde_json::json!(72))
        );
        assert_eq!(reloaded.search_history(), &["needle"]);
    }
}
