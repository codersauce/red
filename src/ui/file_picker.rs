//! Asynchronous workspace file discovery with ignore rules and bounded preview loading.
//!
//! [`FilePicker`] walks from the workspace root without blocking the editor loop, streams
//! discovered paths into a picker, and reads previews on demand. Ignore files and hidden
//! entries follow the configured walker policy; this feature is discovery UI rather than
//! a security boundary for opening paths.

#[cfg(test)]
use crate::editor::Editor;
use crate::ui::PickerView;
mod index;
mod search;

pub(crate) use index::FilePickerCache;
use index::ScanLease;
use search::FileSearch;

#[cfg(test)]
use std::sync::mpsc::{self, Receiver};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use crossterm::event::{self};
use fuzzy_matcher::skim::SkimMatcherV2;
use serde::{Deserialize, Serialize};

use crate::{
    action::{Action, KeyAction},
    config::EditingModel,
    plugin_contract::location::{LocationColumnEncoding, OpenLocationTarget, PluginLocation},
    preferences::PickerFilterSlot,
    theme::Theme,
    ui::RenderBuffer,
};

#[cfg(test)]
use crate::{
    log,
    workspace_paths::{discover_workspace_paths, WorkspacePathOptions},
};

use super::{
    picker::PickerFilterHighlights,
    picker_matching::{match_path, path_match_highlights, PathCandidate},
    Component, Picker, PickerItem,
};

pub struct FilePicker {
    helix_split_keys: bool,
    picker: Picker,
    cache: Arc<FilePickerCache>,
    lease: Option<ScanLease>,
    search: Option<FileSearch>,
    query_generation: u64,
    loading: bool,
    query_pending: bool,
    preserve_selection: bool,
    load_started: std::time::Instant,
    first_results: bool,
    #[cfg(test)]
    receiver: Receiver<FilePickerLoad>,
    #[cfg(test)]
    sender: mpsc::Sender<FilePickerLoad>,
    root_path: PathBuf,
    visibility: FilePickerVisibility,
    filter_slot: PickerFilterSlot,
    load_generation: u64,
}

#[cfg(test)]
struct FilePickerLoad {
    generation: u64,
    result: Result<Vec<PickerItem>, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FilePickerQuery<'a> {
    path: &'a str,
    line: Option<usize>,
}

impl<'a> FilePickerQuery<'a> {
    fn parse(query: &'a str) -> Self {
        let Some((path, line)) = query.rsplit_once(':') else {
            return Self {
                path: query,
                line: None,
            };
        };
        if path.is_empty() || !line.bytes().all(|character| character.is_ascii_digit()) {
            return Self {
                path: query,
                line: None,
            };
        }

        Self {
            path,
            line: (!line.is_empty()).then(|| line.parse().unwrap_or(usize::MAX)),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(default)]
struct FilePickerVisibility {
    hidden: bool,
    ignored: bool,
}

impl FilePickerVisibility {
    fn toggle_all(&mut self) {
        self.hidden = !self.hidden;
        self.ignored = self.hidden;
    }

    /// Labels each widened scope for the picker divider; the default scope has none.
    fn badges(self) -> Vec<String> {
        [(self.hidden, "+hidden"), (self.ignored, "+ignored")]
            .into_iter()
            .filter(|(enabled, _)| *enabled)
            .map(|(_, label)| label.to_string())
            .collect()
    }
}

impl FilePicker {
    pub(crate) fn for_view(
        view: &PickerView<'_>,
        cache: Arc<FilePickerCache>,
        root_path: PathBuf,
    ) -> Self {
        let mut picker = Self::from_parts(view, cache, root_path);
        picker.start_load(false);
        picker
    }

    #[cfg(test)]
    fn loading(editor: &Editor) -> Self {
        Self::loading_with_root(editor, PathBuf::from("."))
    }

    pub(crate) fn from_parts(
        view: &PickerView<'_>,
        cache: Arc<FilePickerCache>,
        root_path: PathBuf,
    ) -> Self {
        #[cfg(test)]
        let (sender, receiver) = mpsc::channel();
        let score_matcher = SkimMatcherV2::default();
        let highlight_matcher = SkimMatcherV2::default();
        let mut picker = Picker::builder()
            .title("Find Files")
            .items(vec![])
            .filter_action(move |item, query| file_match_score(&score_matcher, item, query))
            .incremental_filter()
            .filter_tie_breaker(|item| item.id.len())
            .filter_highlight_action(move |item, query| {
                file_match_highlights(&highlight_matcher, item, query)
            })
            .history_key("find_files")
            .build(view);
        picker.set_accept_label("open");
        picker.set_empty_message(Some("Loading files…".to_string()));
        picker.enable_filter_reset();

        let filter_slot = view
            .preferences
            .picker_filter_slot(&root_path, crate::preferences::PickerFilterKind::Files);
        let visibility = filter_slot
            .load()
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default();

        FilePicker {
            helix_split_keys: cfg!(feature = "helix") && view.editing_model == EditingModel::Helix,
            picker,
            cache,
            lease: None,
            search: None,
            query_generation: 0,
            loading: true,
            query_pending: false,
            preserve_selection: false,
            load_started: std::time::Instant::now(),
            first_results: false,
            #[cfg(test)]
            receiver,
            #[cfg(test)]
            sender,
            root_path,
            visibility,
            filter_slot,
            load_generation: 0,
        }
    }

    fn open_target(&self, ev: &event::Event) -> Option<OpenLocationTarget> {
        let event::Event::Key(key) = ev else {
            return None;
        };
        if key.kind == event::KeyEventKind::Release {
            return None;
        }
        match (key.code, key.modifiers) {
            (event::KeyCode::Enter, _) => Some(OpenLocationTarget::Current),
            (event::KeyCode::Char('s'), event::KeyModifiers::CONTROL) if self.helix_split_keys => {
                Some(OpenLocationTarget::Horizontal)
            }
            (event::KeyCode::Char('v'), event::KeyModifiers::CONTROL) if self.helix_split_keys => {
                Some(OpenLocationTarget::Vertical)
            }
            _ => None,
        }
    }

    fn open_selected(&self, target: OpenLocationTarget) -> Option<KeyAction> {
        if self.query_pending {
            return Some(KeyAction::Single(Action::Refresh));
        }
        let Some(path) = self.picker.selected_item() else {
            return (target != OpenLocationTarget::Current)
                .then_some(KeyAction::Single(Action::CloseDialog));
        };
        let action = match FilePickerQuery::parse(self.picker.query()).line {
            Some(line) => Action::OpenLocation(
                PluginLocation {
                    path,
                    line: line.saturating_sub(1),
                    column: 0,
                    column_encoding: LocationColumnEncoding::Utf8Byte,
                },
                target,
            ),
            None => match target {
                OpenLocationTarget::Current => Action::OpenFile(path),
                OpenLocationTarget::Horizontal => Action::SplitHorizontalWithFile(path),
                OpenLocationTarget::Vertical => Action::SplitVerticalWithFile(path),
            },
        };
        Some(self.picker.finish_selection(action))
    }

    fn start_load(&mut self, refresh: bool) {
        self.load_generation = self.load_generation.wrapping_add(1);
        // Dropping the old query never joins its worker on the UI thread.
        self.search = None;
        self.lease = None;
        let lease = self
            .cache
            .acquire(&self.root_path, self.visibility, refresh);
        let search = FileSearch::new(&lease);
        self.query_generation = search.request(self.picker.query());
        self.search = Some(search);
        self.lease = Some(lease);
        self.loading = true;
        self.query_pending = true;
        self.preserve_selection = false;
        self.load_started = std::time::Instant::now();
        self.first_results = false;
        self.picker.enable_background_filter();
        self.picker
            .set_empty_message(Some("Loading files…".to_string()));
        self.picker.set_status(Some("Scanning…".to_string()));
        self.picker.set_badges(self.visibility.badges());
        self.picker.set_busy(true);
    }

    fn set_visibility(&mut self, visibility: FilePickerVisibility) -> KeyAction {
        self.visibility = visibility;
        self.filter_slot.save(serde_json::json!(visibility));
        self.start_load(false);
        KeyAction::Single(Action::Refresh)
    }

    #[cfg(test)]
    fn apply_load(&mut self, load: FilePickerLoad) -> bool {
        if load.generation != self.load_generation {
            return false;
        }

        self.loading = false;
        match load.result {
            Ok(items) => {
                self.picker
                    .replace_structured_items_with_preview_root(items, self.root_path.clone());
                self.picker
                    .set_empty_message(Some("No matching files".to_string()));
            }
            Err(err) => {
                log!("file picker load failed: {}", err);
                self.picker.replace_structured_items(vec![]);
                self.picker.set_empty_error("Could not load files");
            }
        }
        true
    }
}

impl Component for FilePicker {
    fn shortcut_context(&self) -> &str {
        "Files"
    }
    fn surface_actions(&self) -> Vec<super::UiAction> {
        let mut actions = self.picker.surface_actions();
        actions.extend(super::reference_actions(&[
            ("Files", "Ctrl+e", "Toggle hidden and ignored files"),
            ("Files", "Ctrl+r", "Refresh file index"),
            ("Files", ">", "Open commands when the query is empty"),
        ]));
        if self.helix_split_keys {
            actions.extend(super::reference_actions(&[
                ("Files", "Ctrl+v", "Open in a vertical split"),
                ("Files", "Ctrl+s", "Open in a horizontal split"),
            ]));
        }
        actions
    }

    fn tick(&mut self) -> anyhow::Result<bool> {
        let mut changed = self.picker.tick()?;
        #[cfg(test)]
        while let Ok(load) = self.receiver.try_recv() {
            changed |= self.apply_load(load);
        }
        if let Some(result) = self.search.as_ref().and_then(FileSearch::take_result) {
            if result.generation != self.query_generation {
                return Ok(changed);
            }
            let selected = self
                .preserve_selection
                .then(|| self.picker.selected_item())
                .flatten()
                .and_then(|path| result.selection(&path));
            self.loading = !result.done;
            self.query_pending = false;
            if !self.first_results && !result.order.is_empty() {
                crate::log!(
                    "[file-picker] first visible results after {:?}",
                    self.load_started.elapsed()
                );
                self.first_results = true;
            }
            let failed = result.error.is_some();
            if result.done && !failed {
                if let Some(retired) = self.lease.as_mut().and_then(|lease| lease.fallback.take()) {
                    rayon::spawn(move || drop(retired));
                }
            }
            let status = if let Some(error) = result.error {
                Some(format!("Incomplete: {error}"))
            } else if !result.done {
                Some(format!(
                    "{} {} files",
                    if result.refreshing {
                        "Refreshing…"
                    } else {
                        "Scanning…"
                    },
                    result.discovered
                ))
            } else {
                None
            };
            self.picker.apply_background_items(
                result.items,
                result.order,
                self.root_path.clone(),
                selected,
            );
            self.picker.set_status(status);
            self.picker.set_busy(!result.done);
            if failed {
                self.picker.set_empty_error("Could not load files");
            } else {
                self.picker.set_empty_message(Some(
                    if result.done {
                        "No matching files"
                    } else {
                        "Loading files…"
                    }
                    .to_string(),
                ));
            }
            changed = true;
        }
        Ok(changed)
    }

    fn handle_event(&mut self, ev: &event::Event) -> Option<KeyAction> {
        if self.picker.is_filter_reset_event(ev) {
            return Some(self.set_visibility(FilePickerVisibility::default()));
        }
        if self.picker.is_accept_click(ev) {
            return self.handle_event(&super::picker::ENTER);
        }
        if self.picker.query().is_empty()
            && matches!(
                ev,
                event::Event::Key(key)
                    if key.code == event::KeyCode::Char('>')
                        && !key.modifiers.intersects(
                            event::KeyModifiers::CONTROL | event::KeyModifiers::ALT
                        )
            )
        {
            return Some(KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::CommandPalette,
            ]));
        }
        if matches!(
            ev,
            event::Event::Key(key)
                if key.code == event::KeyCode::Char('e')
                    && key.modifiers.contains(event::KeyModifiers::CONTROL)
        ) {
            let mut visibility = self.visibility;
            visibility.toggle_all();
            return Some(self.set_visibility(visibility));
        }
        if matches!(ev, event::Event::Key(key) if key.code == event::KeyCode::Char('r') && key.modifiers.contains(event::KeyModifiers::CONTROL))
        {
            self.start_load(true);
            return Some(KeyAction::Single(Action::Refresh));
        }
        if let Some(target) = self.open_target(ev) {
            return self.open_selected(target);
        }
        let selected_before = self.picker.selected_item();
        let action = self.picker.handle_event(ev);
        // Follow the best match as batches arrive until the user navigates.
        // Pinning the initial automatic selection can hide later exact matches.
        if self.picker.selected_item() != selected_before {
            self.preserve_selection = true;
        }
        if let Some(search) = &self.search {
            let generation = search.request(self.picker.query());
            if generation != self.query_generation {
                self.query_generation = generation;
                self.query_pending = true;
                self.preserve_selection = false;
                self.picker.set_status(Some("Searching…".to_string()));
                self.picker.set_busy(true);
            }
        }
        action
    }

    fn draw(&self, buffer: &mut RenderBuffer) -> anyhow::Result<()> {
        self.picker.draw(buffer)
    }

    fn resize(&mut self, viewport_width: usize, viewport_height: usize) -> bool {
        self.picker.resize(viewport_width, viewport_height)
    }

    fn set_theme(&mut self, theme: &Theme) {
        self.picker.apply_theme(theme);
    }

    fn cursor_position(&self) -> Option<(usize, usize)> {
        self.picker.cursor_position()
    }
}

/// Builds row metadata on the discovery worker; location previews remain lazy.
fn prepare_file_picker_items(files: Vec<String>) -> Vec<PickerItem> {
    files
        .into_iter()
        .map(|path| {
            let relative = Path::new(&path);
            let label = relative
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.clone());
            let annotation = relative
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map(|parent| parent.to_string_lossy().into_owned());
            PickerItem {
                id: path,
                icon: None,
                label,
                kind: Some("FilePath".to_string()),
                annotation,
                detail: None,
                data: serde_json::Value::Null,
                matches: Vec::new(),
                detail_matches: Vec::new(),
                preview: None,
            }
        })
        .collect()
}

fn file_match_score(matcher: &SkimMatcherV2, item: &PickerItem, query: &str) -> Option<i64> {
    let query = FilePickerQuery::parse(query).path;
    match_path(
        matcher,
        PathCandidate::new(&item.id, &item.label, item.annotation.as_deref()),
        query,
    )
    .map(|matched| matched.score)
}

fn file_match_highlights(
    matcher: &SkimMatcherV2,
    item: &PickerItem,
    query: &str,
) -> PickerFilterHighlights {
    let query = FilePickerQuery::parse(query).path;
    path_match_highlights(
        matcher,
        PathCandidate::new(&item.id, &item.label, item.annotation.as_deref()),
        query,
    )
}

#[cfg(test)]
fn load_file_picker_items(
    root_path: &Path,
    visibility: FilePickerVisibility,
) -> anyhow::Result<Vec<String>> {
    let (entries, _) = discover_workspace_paths(
        root_path,
        WorkspacePathOptions {
            hidden: visibility.hidden,
            ignored: visibility.ignored,
            directories: false,
            max_entries: None,
        },
    )?;
    Ok(entries.into_iter().map(|entry| entry.path).collect())
}

#[cfg(test)]
mod tests {
    use std::{
        fs, thread,
        time::{Duration, Instant},
    };

    use super::*;
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    use crate::{
        action::KeyAction,
        buffer::Buffer,
        color::Color,
        config::Config,
        editor::Editor,
        lsp::LspManager,
        theme::{Style, Theme},
    };

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("red-file-picker-{name}-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            _ = fs::remove_dir_all(&self.0);
        }
    }

    fn test_editor() -> Editor {
        test_editor_with_theme(Theme::default())
    }

    fn test_editor_with_theme(theme: Theme) -> Editor {
        test_editor_with_config(Config::default(), theme)
    }

    fn test_editor_with_config(config: Config, theme: Theme) -> Editor {
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let buffer = Buffer::new(None, String::new());

        Editor::with_size(lsp, 80, 24, config, theme, vec![buffer]).unwrap()
    }

    fn key(code: KeyCode) -> Event {
        Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn ctrl_key(character: char) -> Event {
        Event::Key(KeyEvent::new(
            KeyCode::Char(character),
            KeyModifiers::CONTROL,
        ))
    }

    fn send_load(picker: &FilePicker, generation: u64, result: Result<Vec<String>, String>) {
        picker
            .sender
            .send(FilePickerLoad {
                generation,
                result: result.map(prepare_file_picker_items),
            })
            .unwrap();
    }

    fn wait_for_load(picker: &mut FilePicker) {
        let started = Instant::now();
        loop {
            picker.tick().unwrap();
            if !picker.loading {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "file picker load did not finish"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn buffer_text(buffer: &RenderBuffer) -> String {
        buffer
            .cells
            .chunks(buffer.width)
            .map(|row| row.iter().map(|cell| cell.c).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn selected_file(picker: &mut FilePicker) -> String {
        let Some(KeyAction::Multiple(actions)) = picker.handle_event(&key(KeyCode::Enter)) else {
            panic!("expected file picker selection actions");
        };
        actions
            .into_iter()
            .find_map(|action| match action {
                Action::OpenFile(path) => Some(path),
                _ => None,
            })
            .expect("file picker selection should open a file")
    }

    fn picker_item(path: &str) -> PickerItem {
        let path = Path::new(path);
        PickerItem {
            id: path.to_string_lossy().into_owned(),
            icon: None,
            label: path.file_name().unwrap().to_string_lossy().into_owned(),
            kind: Some("FilePath".to_string()),
            annotation: path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map(|parent| parent.to_string_lossy().into_owned()),
            detail: None,
            data: serde_json::Value::Null,
            matches: Vec::new(),
            detail_matches: Vec::new(),
            preview: None,
        }
    }

    fn rendered_text_start(buffer: &RenderBuffer, needle: &str) -> usize {
        for (row_index, row) in buffer.cells.chunks(buffer.width).enumerate() {
            let text = row.iter().map(|cell| cell.c).collect::<String>();
            if let Some(byte_column) = text.find(needle) {
                let column = text[..byte_column].chars().count();
                return row_index * buffer.width + column;
            }
        }
        panic!("{needle:?} was not rendered");
    }

    #[test]
    #[ignore = "manual performance benchmark for large workspaces"]
    fn file_picker_large_workspace_performance() {
        const SAMPLES: usize = 5;
        const QUERIES: [&str; 5] = [
            "thread",
            "agent",
            "config",
            "workspace",
            "codex-rs/core/src",
        ];

        let editor = test_editor();
        let benchmark_root = std::env::var_os("RED_FILE_PICKER_BENCH_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let files = if std::env::var_os("RED_FILE_PICKER_BENCH_ROOT").is_some() {
            let started = Instant::now();
            let files = load_file_picker_items(&benchmark_root, FilePickerVisibility::default())
                .expect("benchmark workspace should be readable");
            eprintln!(
                "file-picker benchmark discovery: files={} elapsed={:?} root={}",
                files.len(),
                started.elapsed(),
                benchmark_root.display(),
            );
            files
        } else {
            const NAMES: [&str; 12] = [
                "thread",
                "agent",
                "config",
                "workspace",
                "client",
                "protocol",
                "session",
                "approval",
                "terminal",
                "message",
                "history",
                "review",
            ];
            (0..12_000)
                .map(|index| {
                    format!(
                        "codex-rs/crate_{:02}/src/{}_{index:05}.rs",
                        index % 96,
                        NAMES[index % NAMES.len()],
                    )
                })
                .collect()
        };
        assert!(files.len() >= 5_000, "benchmark requires a large workspace");

        let mut installation_samples = Vec::with_capacity(SAMPLES);
        let mut query_samples = vec![Vec::with_capacity(SAMPLES); QUERIES.len()];
        let mut draw_samples = vec![Vec::with_capacity(SAMPLES); QUERIES.len()];
        let mut slowest_keystrokes = Vec::with_capacity(SAMPLES);

        for _ in 0..SAMPLES {
            let mut picker = FilePicker::loading_with_root(&editor, benchmark_root.clone());
            send_load(&picker, picker.load_generation, Ok(files.clone()));
            let started = Instant::now();
            assert!(picker.tick().expect("benchmark load should succeed"));
            installation_samples.push(started.elapsed());
            let mut buffer = RenderBuffer::new(80, 24, &Style::default());
            let mut slowest_keystroke = Duration::ZERO;

            for (query_index, query) in QUERIES.iter().enumerate() {
                while !picker.picker.query().is_empty() {
                    picker.handle_event(&key(KeyCode::Backspace));
                }
                let mut query_elapsed = Duration::ZERO;
                let mut draw_elapsed = Duration::ZERO;
                for character in query.chars() {
                    let started = Instant::now();
                    picker.handle_event(&key(KeyCode::Char(character)));
                    let elapsed = started.elapsed();
                    query_elapsed += elapsed;
                    slowest_keystroke = slowest_keystroke.max(elapsed);
                    let started = Instant::now();
                    picker
                        .draw(&mut buffer)
                        .expect("benchmark draw should succeed");
                    draw_elapsed += started.elapsed();
                }
                query_samples[query_index].push(query_elapsed);
                draw_samples[query_index].push(draw_elapsed);
            }
            slowest_keystrokes.push(slowest_keystroke);
        }

        let median = |samples: &mut [Duration]| {
            samples.sort_unstable();
            samples[samples.len() / 2]
        };
        eprintln!(
            "file-picker benchmark: files={} samples={SAMPLES} install={:?} slowest_key={:?}",
            files.len(),
            median(&mut installation_samples),
            median(&mut slowest_keystrokes),
        );
        for (index, query) in QUERIES.iter().enumerate() {
            eprintln!(
                "file-picker benchmark query={query:?}: filtering={:?} drawing={:?}",
                median(&mut query_samples[index]),
                median(&mut draw_samples[index]),
            );
        }
    }

    #[test]
    #[ignore = "manual streaming benchmark against a large read-only checkout"]
    fn file_picker_streaming_large_workspace_performance() {
        use sha2::{Digest, Sha256};
        let root = PathBuf::from(
            std::env::var_os("RED_FILE_PICKER_BENCH_ROOT").expect("set RED_FILE_PICKER_BENCH_ROOT"),
        );
        let editor = test_editor();
        let mut buffer = RenderBuffer::new(100, 36, &Style::default());
        let mut ticks = Vec::new();
        let mut draws = Vec::new();
        let mut pump = |picker: &mut FilePicker| {
            let started = Instant::now();
            let changed = picker.tick().unwrap();
            ticks.push(started.elapsed().as_micros() as u64);
            if changed {
                let started = Instant::now();
                picker.draw(&mut buffer).unwrap();
                draws.push(started.elapsed().as_micros() as u64);
            }
        };
        let started = Instant::now();
        let mut picker = FilePicker::new(&editor, root.clone()).unwrap();
        let mut first = None;
        loop {
            pump(&mut picker);
            if first.is_none() && picker.first_results {
                first = Some(started.elapsed());
            }
            if !picker.loading {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(180),
                "discovery timed out"
            );
            thread::sleep(Duration::from_millis(2));
        }
        let discovery = started.elapsed();
        let snapshot = picker.lease.as_ref().unwrap().scan.snapshot();
        assert!(snapshot.error.is_none(), "{:?}", snapshot.error);
        let count = snapshot.items.len();
        let mut digest = Sha256::new();
        for index in snapshot.empty_order.as_ref().unwrap().iter() {
            digest.update(snapshot.items[*index].id.as_bytes());
            digest.update([0]);
        }
        let digest = format!("{:x}", digest.finalize());
        let mut inputs = Vec::new();
        let mut queries = Vec::new();
        for query in [
            "kafka.py",
            "worker.py",
            "chatgpt/chatgpt-code-worker",
            "kafka.py:42",
        ] {
            while !picker.picker.query().is_empty() {
                picker.handle_event(&key(KeyCode::Backspace));
            }
            let started = Instant::now();
            for character in query.chars() {
                let input = Instant::now();
                picker.handle_event(&key(KeyCode::Char(character)));
                inputs.push(input.elapsed().as_micros() as u64);
            }
            while picker.query_pending {
                pump(&mut picker);
                assert!(
                    started.elapsed() < Duration::from_secs(30),
                    "query timed out"
                );
                thread::sleep(Duration::from_millis(2));
            }
            queries.push(started.elapsed().as_millis() as u64);
        }
        drop(picker);
        let mut reopen = Vec::new();
        for _ in 0..3 {
            let started = Instant::now();
            let mut picker = FilePicker::new(&editor, root.clone()).unwrap();
            while !picker.first_results {
                pump(&mut picker);
                assert!(
                    started.elapsed() < Duration::from_secs(30),
                    "cached reopen timed out"
                );
                thread::sleep(Duration::from_millis(2));
            }
            reopen.push(started.elapsed().as_millis() as u64);
        }
        let mut picker = FilePicker::new(&editor, root.clone()).unwrap();
        picker.handle_event(&ctrl_key('r'));
        let cancelled = Instant::now();
        drop(picker);
        let cancel_us = cancelled.elapsed().as_micros() as u64;
        let p95 = |samples: &mut Vec<u64>| {
            samples.sort_unstable();
            samples[(samples.len() - 1) * 95 / 100]
        };
        eprintln!(
            "file-picker streaming benchmark: {}",
            serde_json::json!({
                "files": count, "path_sha256": digest, "first_results_ms": first.unwrap().as_millis(),
                "complete_ms": discovery.as_millis(), "reopen_ms": reopen, "query_ms": queries,
                "input_p95_us": p95(&mut inputs), "tick_p95_us": p95(&mut ticks), "draw_p95_us": p95(&mut draws), "cancel_us": cancel_us,
            })
        );
        if std::env::var_os("RED_FILE_PICKER_VERIFY_PARITY").is_some() {
            let serial_started = Instant::now();
            let serial = load_file_picker_items(&root, FilePickerVisibility::default()).unwrap();
            let serial_elapsed = serial_started.elapsed();
            let mut expected = Sha256::new();
            for path in &serial {
                expected.update(path.as_bytes());
                expected.update([0]);
            }
            assert_eq!(count, serial.len());
            assert_eq!(digest, format!("{:x}", expected.finalize()));
            eprintln!("file-picker complete file-set parity: passed ({count} files)");
            eprintln!("file-picker serial discovery baseline: {serial_elapsed:?}");
        }
    }

    #[test]
    fn background_picker_only_preserves_selection_after_navigation() {
        let editor = test_editor();
        let root = TestDir::new("manual-selection");
        fs::write(root.path().join("alpha.py"), "").unwrap();
        fs::write(root.path().join("beta.py"), "").unwrap();
        let mut picker = FilePicker::new(&editor, root.path().to_path_buf()).unwrap();
        wait_for_load(&mut picker);
        assert_eq!(picker.picker.selected_item().as_deref(), Some("alpha.py"));
        assert!(!picker.preserve_selection);

        picker.handle_event(&key(KeyCode::Down));
        assert_eq!(picker.picker.selected_item().as_deref(), Some("beta.py"));
        assert!(picker.preserve_selection);

        picker.handle_event(&key(KeyCode::Char('a')));
        assert!(!picker.preserve_selection);
        let deadline = Instant::now() + Duration::from_secs(5);
        while picker.query_pending {
            picker.tick().unwrap();
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(picker.picker.selected_item().as_deref(), Some("alpha.py"));
        assert!(!picker.preserve_selection);
    }

    #[test]
    fn background_picker_waits_for_the_current_query_before_accepting() {
        let editor = test_editor();
        let root = TestDir::new("pending-query");
        fs::write(root.path().join("alpha.py"), "").unwrap();
        fs::write(root.path().join("beta.py"), "").unwrap();
        let mut picker = FilePicker::new(&editor, root.path().to_path_buf()).unwrap();
        wait_for_load(&mut picker);
        picker.handle_event(&key(KeyCode::Char('b')));
        assert_eq!(
            picker.handle_event(&key(KeyCode::Enter)),
            Some(KeyAction::Single(Action::Refresh))
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while picker.query_pending {
            picker.tick().unwrap();
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(selected_file(&mut picker), "beta.py");
    }

    #[test]
    fn background_picker_missing_root_leaves_loading_state() {
        let editor = test_editor();
        let root = TestDir::new("missing-root");
        let mut picker = FilePicker::new(&editor, root.path().join("missing")).unwrap();
        wait_for_load(&mut picker);
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());
        picker.draw(&mut buffer).unwrap();
        assert!(buffer_text(&buffer).contains("Could not load files"));
        assert!(!picker.loading);
    }

    #[test]
    fn file_picker_query_extracts_numeric_line_suffixes() {
        assert_eq!(
            FilePickerQuery::parse("sona:123"),
            FilePickerQuery {
                path: "sona",
                line: Some(123),
            }
        );
        assert_eq!(
            FilePickerQuery::parse("sona:"),
            FilePickerQuery {
                path: "sona",
                line: None,
            }
        );
        assert_eq!(
            FilePickerQuery::parse("sona:0"),
            FilePickerQuery {
                path: "sona",
                line: Some(0),
            }
        );
        for query in ["sona", "sona:abc", "sona:12x", ":123"] {
            assert_eq!(
                FilePickerQuery::parse(query),
                FilePickerQuery {
                    path: query,
                    line: None,
                }
            );
        }
        let oversized = format!("sona:{}0", usize::MAX);
        assert_eq!(FilePickerQuery::parse(&oversized).line, Some(usize::MAX));
    }

    #[test]
    fn file_picker_draws_loading_message_before_files_arrive() {
        let editor = test_editor();
        let picker = FilePicker::loading(&editor);
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());

        picker.draw(&mut buffer).unwrap();

        assert!(buffer_text(&buffer).contains("Loading files…"));
    }

    #[cfg(feature = "helix")]
    #[test]
    fn helix_picker_splits_keep_history_and_line_suffixes() {
        let config = Config {
            editing_model: EditingModel::Helix,
            ..Default::default()
        };
        let editor = test_editor_with_config(config, Theme::default());
        let mut picker = FilePicker::loading(&editor);
        send_load(&picker, picker.load_generation, Ok(vec!["tutor".into()]));
        picker.tick().unwrap();
        for (key, expected) in [
            ('v', Action::SplitVerticalWithFile("tutor".into())),
            ('s', Action::SplitHorizontalWithFile("tutor".into())),
        ] {
            assert_eq!(
                picker.handle_event(&ctrl_key(key)),
                Some(KeyAction::Multiple(vec![Action::CloseDialog, expected]))
            );
        }
        for c in "tutor:7".chars() {
            picker.handle_event(&key(KeyCode::Char(c)));
        }
        for (key, target) in [
            ('v', OpenLocationTarget::Vertical),
            ('s', OpenLocationTarget::Horizontal),
        ] {
            assert_eq!(
                picker.handle_event(&ctrl_key(key)),
                Some(KeyAction::Multiple(vec![
                    Action::RecordPickerHistory {
                        key: "find_files".into(),
                        query: "tutor:7".into()
                    },
                    Action::CloseDialog,
                    Action::OpenLocation(
                        PluginLocation {
                            path: "tutor".into(),
                            line: 6,
                            column: 0,
                            column_encoding: LocationColumnEncoding::Utf8Byte,
                        },
                        target,
                    ),
                ]))
            );
        }
        picker.query_pending = true;
        assert_eq!(
            picker.handle_event(&ctrl_key('v')),
            Some(KeyAction::Single(Action::Refresh))
        );
    }

    #[test]
    fn vim_picker_keeps_split_shortcuts_unbound() {
        let mut picker = FilePicker::loading(&test_editor());
        send_load(&picker, picker.load_generation, Ok(vec!["tutor".into()]));
        picker.tick().unwrap();
        assert_eq!(picker.handle_event(&ctrl_key('v')), None);
        assert_eq!(picker.handle_event(&ctrl_key('s')), None);
        assert_eq!(selected_file(&mut picker), "tutor");
    }

    #[test]
    fn file_picker_populates_items_after_load_finishes() {
        let editor = test_editor();
        let mut picker = FilePicker::loading(&editor);

        picker.handle_event(&key(KeyCode::Char('m')));
        send_load(
            &picker,
            picker.load_generation,
            Ok(vec!["src/main.rs".to_string()]),
        );

        assert!(picker.tick().unwrap());
        assert_eq!(
            picker.handle_event(&key(KeyCode::Enter)),
            Some(KeyAction::Multiple(vec![
                Action::RecordPickerHistory {
                    key: "find_files".to_string(),
                    query: "m".to_string(),
                },
                Action::CloseDialog,
                Action::OpenFile("src/main.rs".to_string()),
            ]))
        );
    }

    #[test]
    fn file_picker_keeps_matches_while_typing_a_line_suffix() {
        let editor = test_editor();
        let mut picker = FilePicker::loading(&editor);
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());
        send_load(
            &picker,
            picker.load_generation,
            Ok(vec![
                "src/source_name.rs".to_string(),
                "src/other.rs".to_string(),
            ]),
        );
        assert!(picker.tick().unwrap());

        for character in "sona:123".chars() {
            picker.handle_event(&key(KeyCode::Char(character)));
            picker.draw(&mut buffer).unwrap();
            assert!(
                buffer_text(&buffer).contains("source_name.rs"),
                "matching file disappeared while typing {:?}",
                picker.picker.query(),
            );
        }

        assert_eq!(
            picker.handle_event(&key(KeyCode::Enter)),
            Some(KeyAction::Multiple(vec![
                Action::RecordPickerHistory {
                    key: "find_files".to_string(),
                    query: "sona:123".to_string(),
                },
                Action::CloseDialog,
                Action::OpenLocation(
                    PluginLocation {
                        path: "src/source_name.rs".to_string(),
                        line: 122,
                        column: 0,
                        column_encoding: LocationColumnEncoding::Utf8Byte,
                    },
                    OpenLocationTarget::Current,
                ),
            ]))
        );
    }

    #[test]
    fn file_picker_opens_files_normally_for_an_incomplete_line_suffix() {
        let editor = test_editor();
        let mut picker = FilePicker::loading(&editor);
        send_load(
            &picker,
            picker.load_generation,
            Ok(vec!["src/source_name.rs".to_string()]),
        );
        assert!(picker.tick().unwrap());

        for character in "sona:".chars() {
            picker.handle_event(&key(KeyCode::Char(character)));
        }

        assert_eq!(
            picker.handle_event(&key(KeyCode::Enter)),
            Some(KeyAction::Multiple(vec![
                Action::RecordPickerHistory {
                    key: "find_files".to_string(),
                    query: "sona:".to_string(),
                },
                Action::CloseDialog,
                Action::OpenFile("src/source_name.rs".to_string()),
            ]))
        );
    }

    #[test]
    fn file_picker_preserves_filename_ranking_with_a_line_suffix() {
        let editor = test_editor();
        let mut picker = FilePicker::loading(&editor);
        send_load(
            &picker,
            picker.load_generation,
            Ok(vec![
                "main/lib.rs".to_string(),
                "deep/src/main.rs".to_string(),
            ]),
        );
        assert!(picker.tick().unwrap());

        for character in "main:7".chars() {
            picker.handle_event(&key(KeyCode::Char(character)));
        }

        assert_eq!(
            picker.handle_event(&key(KeyCode::Enter)),
            Some(KeyAction::Multiple(vec![
                Action::RecordPickerHistory {
                    key: "find_files".to_string(),
                    query: "main:7".to_string(),
                },
                Action::CloseDialog,
                Action::OpenLocation(
                    PluginLocation {
                        path: "deep/src/main.rs".to_string(),
                        line: 6,
                        column: 0,
                        column_encoding: LocationColumnEncoding::Utf8Byte,
                    },
                    OpenLocationTarget::Current,
                ),
            ]))
        );
    }

    #[tokio::test]
    async fn file_picker_line_suffix_opens_and_clamps_the_requested_line() {
        let mut editor = test_editor();
        let root = TestDir::new("line-suffix");
        let path = root.path().join("source_name.rs");
        let contents = (1..=130)
            .map(|line| format!("line {line}\n"))
            .collect::<String>();
        fs::write(&path, contents).unwrap();

        for (query, expected_line) in [("sona:123", 122), ("sona:999", 129), ("sona:0", 0)] {
            let mut picker = FilePicker::loading(&editor);
            send_load(
                &picker,
                picker.load_generation,
                Ok(vec![path.to_string_lossy().into_owned()]),
            );
            assert!(picker.tick().unwrap());
            for character in query.chars() {
                picker.handle_event(&key(KeyCode::Char(character)));
            }
            let Some(KeyAction::Multiple(actions)) = picker.handle_event(&key(KeyCode::Enter))
            else {
                panic!("expected file picker selection actions");
            };
            let action = actions
                .into_iter()
                .find(|action| matches!(action, Action::OpenLocation(_, _)))
                .expect("line suffix should select a file location");
            editor.test_execute_production_action(action).await.unwrap();

            assert_eq!(editor.test_buffer_line(), expected_line, "query {query}");
        }
    }

    #[test]
    fn file_picker_filters_full_paths_but_displays_basename_and_parent() {
        let editor = test_editor();
        let mut picker = FilePicker::loading(&editor);
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());

        for character in "husk-parser".chars() {
            picker.handle_event(&key(KeyCode::Char(character)));
        }
        send_load(
            &picker,
            picker.load_generation,
            Ok(vec!["crates/husk-parser/src/lib.rs".to_string()]),
        );

        assert!(picker.tick().unwrap());
        picker.draw(&mut buffer).unwrap();
        let text = buffer_text(&buffer);
        assert!(text.contains("lib.rs crates/husk-parser/src"), "{text}");
        assert!(text.contains("1/1"), "{text}");
        assert_eq!(
            picker.handle_event(&key(KeyCode::Enter)),
            Some(KeyAction::Multiple(vec![
                Action::RecordPickerHistory {
                    key: "find_files".to_string(),
                    query: "husk-parser".to_string(),
                },
                Action::CloseDialog,
                Action::OpenFile("crates/husk-parser/src/lib.rs".to_string()),
            ]))
        );
    }

    #[test]
    fn file_picker_prefers_shorter_paths_when_match_scores_are_equal() {
        let editor = test_editor();
        let mut picker = FilePicker::loading(&editor);
        for character in "main".chars() {
            picker.handle_event(&key(KeyCode::Char(character)));
        }
        send_load(
            &picker,
            picker.load_generation,
            Ok(vec![
                "crates/husk-cli/src/main.rs".to_string(),
                "crates/husk-lsp/src/main.rs".to_string(),
                "examples/external-hello-plugin/src/main.hk".to_string(),
                "plugins/git_core/src/main.hk".to_string(),
                "plugins/neotree_core/src/main.hk".to_string(),
                "src/main.rs".to_string(),
                "tools/husk-standalone/smoke/src/main.rs".to_string(),
            ]),
        );

        assert!(picker.tick().unwrap());
        for expected in [
            "src/main.rs",
            "crates/husk-cli/src/main.rs",
            "crates/husk-lsp/src/main.rs",
            "plugins/git_core/src/main.hk",
            "plugins/neotree_core/src/main.hk",
            "tools/husk-standalone/smoke/src/main.rs",
            "examples/external-hello-plugin/src/main.hk",
        ] {
            assert_eq!(selected_file(&mut picker), expected);
            picker.handle_event(&key(KeyCode::Down));
        }
    }

    #[test]
    fn file_picker_prefers_filename_matches_over_directory_matches() {
        let editor = test_editor();
        let mut picker = FilePicker::loading(&editor);
        for character in "main".chars() {
            picker.handle_event(&key(KeyCode::Char(character)));
        }
        send_load(
            &picker,
            picker.load_generation,
            Ok(vec![
                "main/lib.rs".to_string(),
                "deep/src/main.rs".to_string(),
                "src/domain/mainland.rs".to_string(),
            ]),
        );

        assert!(picker.tick().unwrap());
        assert_eq!(selected_file(&mut picker), "deep/src/main.rs");
    }

    #[test]
    fn file_picker_prefers_filename_matches_over_shared_parent_matches() {
        let editor = test_editor();
        let mut picker = FilePicker::loading(&editor);
        for character in "recap".chars() {
            picker.handle_event(&key(KeyCode::Char(character)));
        }
        send_load(
            &picker,
            picker.load_generation,
            Ok(vec![
                "codex.fcoury-recap/src/lib.rs".to_string(),
                "codex.fcoury-recap/src/thread_recap.rs".to_string(),
                "codex.fcoury-recap/src/recap.rs".to_string(),
            ]),
        );

        assert!(picker.tick().unwrap());
        assert_eq!(
            selected_file(&mut picker),
            "codex.fcoury-recap/src/recap.rs"
        );
        picker.handle_event(&key(KeyCode::Down));
        assert_eq!(
            selected_file(&mut picker),
            "codex.fcoury-recap/src/thread_recap.rs"
        );
        picker.handle_event(&key(KeyCode::Down));
        assert_eq!(selected_file(&mut picker), "codex.fcoury-recap/src/lib.rs");
    }

    #[test]
    fn file_match_highlights_filename_characters() {
        let highlights = file_match_highlights(
            &SkimMatcherV2::default(),
            &picker_item("src/main.rs"),
            "main",
        );

        assert_eq!(highlights.label, vec![[0, 4]]);
        assert!(highlights.annotation.is_empty());
    }

    #[test]
    fn file_match_highlights_ignore_the_line_suffix() {
        let highlights = file_match_highlights(
            &SkimMatcherV2::default(),
            &picker_item("src/source_name.rs"),
            "sona:123",
        );

        assert_eq!(highlights.label, vec![[0, 2], [7, 9]]);
        assert!(highlights.annotation.is_empty());
    }

    #[test]
    fn file_match_highlights_parent_and_filename_characters() {
        let highlights = file_match_highlights(
            &SkimMatcherV2::default(),
            &picker_item("src/main.rs"),
            "smn",
        );

        assert_eq!(highlights.label, vec![[0, 1], [3, 4]]);
        assert_eq!(highlights.annotation, vec![[0, 1]]);
    }

    #[test]
    fn file_match_highlights_use_character_indices_for_unicode() {
        let highlights = file_match_highlights(
            &SkimMatcherV2::default(),
            &picker_item("src/mäin.rs"),
            "min",
        );

        assert_eq!(highlights.label, vec![[0, 1], [2, 4]]);
    }

    #[test]
    fn file_picker_renders_query_matches_with_the_list_highlight_color() {
        let match_color = Color::Rgb {
            r: 255,
            g: 204,
            b: 102,
        };
        let selected_background = Color::Rgb { r: 0, g: 0, b: 0 };
        let mut theme = Theme::default();
        theme
            .colors
            .insert("list.highlightForeground".to_string(), match_color);
        theme.ui_style.picker_item = Style {
            fg: Some(Color::Rgb { r: 0, g: 0, b: 0 }),
            bg: Some(Color::Rgb {
                r: 255,
                g: 255,
                b: 255,
            }),
            ..Style::default()
        };
        theme.ui_style.picker_selected_item = Style {
            fg: Some(Color::Rgb {
                r: 80,
                g: 250,
                b: 123,
            }),
            bg: Some(selected_background),
            ..Style::default()
        };
        let editor = test_editor_with_theme(theme);
        let mut picker = FilePicker::loading(&editor);
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());
        for character in "main".chars() {
            picker.handle_event(&key(KeyCode::Char(character)));
        }
        send_load(
            &picker,
            picker.load_generation,
            Ok(vec!["src/main.rs".to_string()]),
        );

        assert!(picker.tick().unwrap());
        picker.draw(&mut buffer).unwrap();
        let start = rendered_text_start(&buffer, "main.rs src");
        let row_background = buffer.cells[start + 4].style.bg;

        for cell in &buffer.cells[start..start + 4] {
            assert_eq!(cell.style.fg, Some(match_color));
            assert_eq!(cell.style.bg, row_background);
        }
        assert_ne!(buffer.cells[start + 4].style.fg, Some(match_color));
    }

    #[test]
    fn file_picker_preserves_a_stronger_parent_path_match() {
        let editor = test_editor();
        let mut picker = FilePicker::loading(&editor);
        for character in "src".chars() {
            picker.handle_event(&key(KeyCode::Char(character)));
        }
        send_load(
            &picker,
            picker.load_generation,
            Ok(vec![
                "lib/source.rs".to_string(),
                "src/source.rs".to_string(),
                "src/main.rs".to_string(),
            ]),
        );

        assert!(picker.tick().unwrap());
        assert_eq!(selected_file(&mut picker), "src/main.rs");
        picker.handle_event(&key(KeyCode::Down));
        assert_eq!(selected_file(&mut picker), "src/source.rs");
    }

    #[test]
    fn file_picker_shows_preview_for_selected_file() {
        let editor = test_editor();
        let root = TestDir::new("preview");
        fs::create_dir_all(root.path().join("src")).unwrap();
        fs::write(root.path().join("src/main.rs"), "fn main() {}\n").unwrap();
        let mut picker = FilePicker::loading_with_root(&editor, root.path().to_path_buf());
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());

        send_load(
            &picker,
            picker.load_generation,
            Ok(vec!["src/main.rs".to_string()]),
        );

        assert!(picker.tick().unwrap());
        assert!(picker
            .picker
            .dynamic_items_for_test()
            .iter()
            .all(|item| item.preview.is_none()));
        picker.draw(&mut buffer).unwrap();

        assert!(buffer_text(&buffer).contains("fn main() {}"));
    }

    #[test]
    fn file_picker_draws_error_message_after_load_fails() {
        let editor = test_editor();
        let mut picker = FilePicker::loading(&editor);
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());

        send_load(&picker, picker.load_generation, Err("boom".to_string()));

        assert!(picker.tick().unwrap());
        picker.draw(&mut buffer).unwrap();

        assert!(buffer_text(&buffer).contains("Could not load files"));
    }

    #[test]
    fn file_discovery_honors_hidden_and_ignore_filters() {
        let root = TestDir::new("visibility");
        fs::create_dir_all(root.path().join(".git")).unwrap();
        fs::create_dir_all(root.path().join(".bare")).unwrap();
        fs::create_dir_all(root.path().join(".hidden-dir")).unwrap();
        fs::create_dir_all(root.path().join("nested")).unwrap();
        fs::write(
            root.path().join(".gitignore"),
            "ignored.log\n/root-only.txt\n",
        )
        .unwrap();
        fs::write(
            root.path().join("nested/.gitignore"),
            "*.tmp\n!important.tmp\n",
        )
        .unwrap();
        for file in [
            "visible.txt",
            ".hidden.txt",
            ".hidden-dir/secret.txt",
            "ignored.log",
            "root-only.txt",
            "nested/root-only.txt",
            "nested/drop.tmp",
            "nested/important.tmp",
            ".git/config",
            ".bare/data",
        ] {
            fs::write(root.path().join(file), file).unwrap();
        }

        let files = load_file_picker_items(root.path(), FilePickerVisibility::default()).unwrap();

        assert_eq!(
            files.into_iter().map(PathBuf::from).collect::<Vec<_>>(),
            vec![
                PathBuf::from("nested").join("important.tmp"),
                PathBuf::from("nested").join("root-only.txt"),
                PathBuf::from("visible.txt"),
            ]
        );
    }

    #[test]
    fn expanded_file_discovery_includes_hidden_and_ignored_but_not_vcs_metadata() {
        let root = TestDir::new("expanded");
        fs::create_dir_all(root.path().join(".git")).unwrap();
        fs::create_dir_all(root.path().join(".bare")).unwrap();
        fs::write(root.path().join(".gitignore"), "ignored.log\n").unwrap();
        fs::write(root.path().join(".hidden.txt"), "hidden").unwrap();
        fs::write(root.path().join("ignored.log"), "ignored").unwrap();
        fs::write(root.path().join("visible.txt"), "visible").unwrap();
        fs::write(root.path().join(".git/config"), "git").unwrap();
        fs::write(root.path().join(".bare/data"), "bare").unwrap();

        let files = load_file_picker_items(
            root.path(),
            FilePickerVisibility {
                hidden: true,
                ignored: true,
            },
        )
        .unwrap();

        assert_eq!(
            files,
            vec![
                ".gitignore".to_string(),
                ".hidden.txt".to_string(),
                "ignored.log".to_string(),
                "visible.txt".to_string(),
            ]
        );
    }

    #[test]
    fn ctrl_e_toggles_hidden_and_ignored_files_and_preserves_query() {
        let editor = test_editor();
        let root = TestDir::new("toggle");
        fs::create_dir_all(root.path().join(".git")).unwrap();
        fs::write(root.path().join(".gitignore"), "ignored-match.txt\n").unwrap();
        fs::write(root.path().join("visible-match.txt"), "visible").unwrap();
        fs::write(root.path().join("ignored-match.txt"), "ignored").unwrap();
        let mut picker = FilePicker::new(&editor, root.path().to_path_buf()).unwrap();
        wait_for_load(&mut picker);
        picker.handle_event(&key(KeyCode::Char('m')));

        assert_eq!(
            picker.handle_event(&ctrl_key('e')),
            Some(KeyAction::Single(Action::Refresh))
        );
        assert_eq!(
            picker.visibility,
            FilePickerVisibility {
                hidden: true,
                ignored: true,
            }
        );
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());
        picker.draw(&mut buffer).unwrap();
        assert!(buffer_text(&buffer).contains("+hidden  +ignored"));
        wait_for_load(&mut picker);
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());
        picker.draw(&mut buffer).unwrap();
        let text = buffer_text(&buffer);
        assert!(
            text.contains("+hidden  +ignored") && text.contains("2/3"),
            "badges must stay visible next to the result count:\n{text}"
        );
        let reopened = FilePicker::new(&editor, root.path().to_path_buf()).unwrap();
        assert_eq!(reopened.visibility, picker.visibility);

        let expanded_selection = picker.handle_event(&key(KeyCode::Enter));
        assert_eq!(
            expanded_selection,
            Some(KeyAction::Multiple(vec![
                Action::RecordPickerHistory {
                    key: "find_files".to_string(),
                    query: "m".to_string(),
                },
                Action::CloseDialog,
                Action::OpenFile("ignored-match.txt".to_string()),
            ]))
        );

        let (column, row) = text
            .lines()
            .enumerate()
            .find_map(|(row, line)| {
                let start = line.find("F6 Reset filters")?;
                Some((crate::unicode_utils::display_width(&line[..start]), row))
            })
            .expect("nondefault filters should show a Reset button");
        assert_eq!(
            picker.handle_event(&Event::Mouse(event::MouseEvent {
                kind: event::MouseEventKind::Down(event::MouseButton::Left),
                column: column.try_into().unwrap(),
                row: row.try_into().unwrap(),
                modifiers: event::KeyModifiers::NONE,
            })),
            Some(KeyAction::Single(Action::Refresh))
        );
        assert_eq!(picker.visibility, FilePickerVisibility::default());
        let reopened = FilePicker::new(&editor, root.path().to_path_buf()).unwrap();
        assert_eq!(reopened.visibility, FilePickerVisibility::default());
        wait_for_load(&mut picker);
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());
        picker.draw(&mut buffer).unwrap();
        assert!(!buffer_text(&buffer).contains("+hidden"));
        assert_eq!(
            picker.handle_event(&key(KeyCode::Enter)),
            Some(KeyAction::Multiple(vec![
                Action::RecordPickerHistory {
                    key: "find_files".to_string(),
                    query: "m".to_string(),
                },
                Action::CloseDialog,
                Action::OpenFile("visible-match.txt".to_string()),
            ]))
        );
    }

    #[test]
    fn leading_greater_than_switches_file_picker_to_command_palette() {
        let editor = test_editor();
        let mut picker = FilePicker::loading(&editor);

        assert_eq!(
            picker.handle_event(&Event::Key(KeyEvent::new(
                KeyCode::Char('>'),
                KeyModifiers::SHIFT,
            ))),
            Some(KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::CommandPalette,
            ]))
        );
    }

    #[test]
    fn greater_than_after_file_query_remains_part_of_the_query() {
        let editor = test_editor();
        let mut picker = FilePicker::loading(&editor);
        picker.handle_event(&key(KeyCode::Char('s')));

        picker.handle_event(&Event::Key(KeyEvent::new(
            KeyCode::Char('>'),
            KeyModifiers::SHIFT,
        )));

        assert_eq!(picker.picker.query(), "s>");
    }

    #[test]
    fn stale_file_discovery_results_do_not_replace_the_latest_generation() {
        let editor = test_editor();
        let mut picker = FilePicker::loading(&editor);
        picker.load_generation = 2;
        send_load(&picker, 1, Ok(vec!["stale.txt".to_string()]));
        send_load(&picker, 2, Ok(vec!["current.txt".to_string()]));

        assert!(picker.tick().unwrap());
        assert_eq!(
            picker.handle_event(&key(KeyCode::Enter)),
            Some(KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::OpenFile("current.txt".to_string()),
            ]))
        );
    }
}
