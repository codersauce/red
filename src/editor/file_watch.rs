//! Native open-buffer file watches with a bounded metadata-polling fallback.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        mpsc::{self, Receiver},
        Arc, Condvar, Mutex,
    },
    time::{Duration, Instant, SystemTime},
};

use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};

use crate::{
    buffer::{BufferId, ExternalFileChange},
    notification::{Notice, NotificationSource, Severity},
    plugin::Runtime,
};

use super::{Editor, RenderBuffer};

const OPEN_FILE_POLL_INTERVAL: Duration = Duration::from_millis(250);
/// Programs often empty a file before they write it again. Wait this long for the new text.
const EMPTIED_FILE_WAIT: Duration = Duration::from_millis(750);

struct NativeFileWatcher {
    worker: WatchWorker,
    events: Receiver<notify::Result<Event>>,
}

#[derive(Default)]
struct WatchMailbox {
    pending: Option<HashSet<PathBuf>>,
    stopped: bool,
}

/// A latest-value mailbox: neither submission nor drop waits for native OS calls.
struct WatchWorker(Arc<(Mutex<WatchMailbox>, Condvar)>);

impl WatchWorker {
    fn spawn(
        mut reconcile: impl FnMut(HashSet<PathBuf>) + Send + 'static,
    ) -> std::io::Result<Self> {
        let shared = Arc::new((Mutex::new(WatchMailbox::default()), Condvar::new()));
        let worker_shared = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("red-file-watch".into())
            .spawn(move || loop {
                let paths = {
                    let (lock, wake) = &*worker_shared;
                    let mut mailbox = lock.lock().unwrap();
                    while mailbox.pending.is_none() && !mailbox.stopped {
                        mailbox = wake.wait(mailbox).unwrap();
                    }
                    if mailbox.stopped {
                        break;
                    }
                    mailbox.pending.take().unwrap()
                };
                reconcile(paths);
            })?;
        Ok(Self(shared))
    }

    fn submit(&self, paths: HashSet<PathBuf>) {
        let (lock, wake) = &*self.0;
        lock.lock().unwrap().pending = Some(paths);
        wake.notify_one();
    }
}

impl Drop for WatchWorker {
    fn drop(&mut self) {
        let (lock, wake) = &*self.0;
        lock.lock().unwrap().stopped = true;
        wake.notify_one();
        // The worker owns and drops the native watcher, including any blocking
        // stream shutdown. An in-progress OS call may finish after the editor exits.
    }
}

impl NativeFileWatcher {
    fn spawn() -> std::io::Result<Self> {
        let (sender, events) = mpsc::channel();
        let mut native: Option<RecommendedWatcher> = None;
        let mut attempted = false;
        let mut directories = HashSet::new();
        let worker = WatchWorker::spawn(move |paths| {
            let _span = crate::perf::PerfSpan::start("file_watch:worker_reconcile");
            if !attempted {
                attempted = true;
                let sender = sender.clone();
                match notify::recommended_watcher(move |event| {
                    let _ = sender.send(event);
                }) {
                    Ok(watcher) => native = Some(watcher),
                    Err(error) => {
                        crate::log!("[editor] native open-file watcher unavailable: {error}")
                    }
                }
            }
            let Some(native) = &mut native else {
                return;
            };
            let desired = paths
                .iter()
                .filter_map(|path| existing_parent(path))
                .collect::<HashSet<_>>();
            for directory in directories
                .difference(&desired)
                .cloned()
                .collect::<Vec<_>>()
            {
                let _span = crate::perf::PerfSpan::with_detail(
                    "file_watch:unwatch",
                    directory.display().to_string(),
                );
                if let Err(error) = native.unwatch(&directory) {
                    crate::log!("[editor] failed to stop watching {directory:?}: {error}");
                }
                directories.remove(&directory);
            }
            for directory in desired
                .difference(&directories)
                .cloned()
                .collect::<Vec<_>>()
            {
                let _span = crate::perf::PerfSpan::with_detail(
                    "file_watch:watch",
                    directory.display().to_string(),
                );
                match native.watch(&directory, RecursiveMode::NonRecursive) {
                    Ok(()) => {
                        directories.insert(directory);
                    }
                    Err(error) => crate::log!("[editor] failed to watch {directory:?}: {error}"),
                }
            }
        })?;
        Ok(Self { worker, events })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FileFingerprint {
    Missing,
    Unavailable,
    Present {
        len: u64,
        modified: Option<SystemTime>,
        #[cfg(unix)]
        device: u64,
        #[cfg(unix)]
        inode: u64,
        #[cfg(unix)]
        changed_seconds: i64,
        #[cfg(unix)]
        changed_nanoseconds: i64,
    },
}

impl FileFingerprint {
    fn is_empty(&self) -> bool {
        matches!(self, Self::Present { len: 0, .. })
    }

    fn capture(path: &Path) -> Self {
        let metadata = match std::fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Self::Missing,
            Err(_) => return Self::Unavailable,
        };

        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt as _;

        Self::Present {
            len: metadata.len(),
            modified: metadata.modified().ok(),
            #[cfg(unix)]
            device: metadata.dev(),
            #[cfg(unix)]
            inode: metadata.ino(),
            #[cfg(unix)]
            changed_seconds: metadata.ctime(),
            #[cfg(unix)]
            changed_nanoseconds: metadata.ctime_nsec(),
        }
    }
}

#[derive(Debug)]
struct TrackedFile {
    path: PathBuf,
    fingerprint: FileFingerprint,
    /// When the file became empty, until its change is reported.
    emptied: Option<Instant>,
}

/// Watches every named, non-scratch buffer regardless of workspace or LSP configuration.
pub(super) struct OpenFileWatcher {
    native: Option<NativeFileWatcher>,
    native_attempted: bool,
    submitted_paths: HashSet<PathBuf>,
    files: HashMap<BufferId, TrackedFile>,
    last_poll: Instant,
}

impl Default for OpenFileWatcher {
    fn default() -> Self {
        Self {
            native: None,
            native_attempted: false,
            submitted_paths: HashSet::new(),
            files: HashMap::new(),
            last_poll: Instant::now(),
        }
    }
}

impl OpenFileWatcher {
    /// Returns tracked buffers whose disk state may have changed since the previous tick.
    pub(super) fn poll(&mut self, watched: &[(BufferId, PathBuf)]) -> Vec<BufferId> {
        self.sync_directories(watched);

        let live = watched.iter().map(|(id, _)| *id).collect::<HashSet<_>>();
        self.files.retain(|id, _| live.contains(id));
        for (id, path) in watched {
            match self.files.get_mut(id) {
                Some(tracked) if tracked.path == *path => {}
                Some(tracked) => {
                    tracked.path.clone_from(path);
                    tracked.fingerprint = FileFingerprint::capture(path);
                    tracked.emptied = None;
                }
                None => {
                    self.files.insert(
                        *id,
                        TrackedFile {
                            path: path.clone(),
                            fingerprint: FileFingerprint::capture(path),
                            emptied: None,
                        },
                    );
                }
            }
        }

        let mut changed = HashSet::new();
        if let Some(native) = &self.native {
            while let Ok(event) = native.events.try_recv() {
                match event {
                    Ok(event) => {
                        for (id, tracked) in &self.files {
                            if event
                                .paths
                                .iter()
                                .any(|path| tracked.path == *path || tracked.path.starts_with(path))
                            {
                                changed.insert(*id);
                            }
                        }
                    }
                    Err(error) => crate::log!("[editor] open-file watcher error: {error}"),
                }
            }
        }

        let poll_fallback = self.last_poll.elapsed() >= OPEN_FILE_POLL_INTERVAL;
        if poll_fallback {
            self.last_poll = Instant::now();
        }
        for (id, tracked) in &mut self.files {
            if poll_fallback || changed.contains(id) {
                let current = FileFingerprint::capture(&tracked.path);
                if current != tracked.fingerprint {
                    changed.insert(*id);
                }
                if !current.is_empty() {
                    tracked.emptied = None;
                } else if !tracked.fingerprint.is_empty() {
                    tracked.emptied = Some(Instant::now());
                }
                tracked.fingerprint = current;
            }
            if let Some(emptied) = tracked.emptied {
                if emptied.elapsed() < EMPTIED_FILE_WAIT {
                    changed.remove(id);
                } else {
                    tracked.emptied = None;
                    changed.insert(*id);
                }
            }
        }

        watched
            .iter()
            .filter_map(|(id, _)| changed.contains(id).then_some(*id))
            .collect()
    }

    fn sync_directories(&mut self, watched: &[(BufferId, PathBuf)]) {
        let _span = crate::perf::PerfSpan::start("file_watch:submit");
        if !watched.is_empty() && self.native.is_none() && !self.native_attempted {
            self.native_attempted = true;
            match NativeFileWatcher::spawn() {
                Ok(native) => self.native = Some(native),
                Err(error) => crate::log!("[editor] could not start file-watch worker: {error}"),
            }
        }
        let paths = watched
            .iter()
            .map(|(_, path)| path.clone())
            .collect::<HashSet<_>>();
        if paths != self.submitted_paths {
            if let Some(native) = &self.native {
                native.worker.submit(paths.clone());
            }
            self.submitted_paths = paths;
        }
    }

    #[cfg(test)]
    pub(super) fn force_poll(&mut self) {
        self.last_poll = Instant::now() - OPEN_FILE_POLL_INTERVAL;
    }

    #[cfg(test)]
    pub(super) fn wait_for_emptied_files(&mut self) {
        for file in self.files.values_mut() {
            file.emptied = file.emptied.map(|emptied| emptied - EMPTIED_FILE_WAIT);
        }
    }
}

fn existing_parent(path: &Path) -> Option<PathBuf> {
    let mut parent = path.parent()?;
    while !parent.is_dir() {
        parent = parent.parent()?;
    }
    Some(parent.to_path_buf())
}

impl Editor {
    pub(super) fn publish_external_file_notification(
        &mut self,
        id: BufferId,
        path: &str,
        change: ExternalFileChange,
    ) {
        let verb = match change {
            ExternalFileChange::Modified => "changed",
            ExternalFileChange::Created => "was created",
            ExternalFileChange::Deleted => "was deleted",
        };
        let message = format!(
            "{path} {verb} on disk; :diffdisk compares, :e! reloads, :w <file> saves elsewhere, :w! overwrites"
        );
        let notice = Notice::new(NotificationSource::Editor, Severity::Warning, &message)
            .with_key(format!("external-file:{}", id.as_u64()))
            .with_details(&message);
        match self.publish_notification(notice) {
            Ok(notification_id) => {
                self.external_file_notifications.insert(id, notification_id);
                self.notification_fallback = None;
            }
            Err(error) => {
                self.notification_fallback = Some(crate::notification::single_line(
                    super::truncate_chars(&message, 4_096),
                ));
                crate::log!("could not retain external file notification: {error}");
            }
        }
        self.last_error = Some(message);
    }

    pub(super) fn resolve_external_file_notification(&mut self, id: BufferId) -> bool {
        let Some(notification_id) = self.external_file_notifications.remove(&id) else {
            return false;
        };
        self.notifications.resolve(notification_id).is_ok()
    }

    /// Keeps diff construction and confirmation state out of the recursive action future.
    #[inline(never)]
    pub(super) async fn open_disk_conflict_dialog(&mut self, runtime: &mut Runtime) -> bool {
        let Some(file) = self.current_buffer().file.clone() else {
            self.set_legacy_message(Some("No file name".to_string()));
            return false;
        };
        let on_disk = match crate::file_io::read_text_file(Path::new(&file)) {
            Ok(contents) => Some(contents),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                self.set_legacy_message(Some(error.to_string()));
                return false;
            }
        };
        let disk = on_disk.as_deref().unwrap_or("[file was deleted on disk]\n");
        let local = self.current_buffer().contents();
        let diff = similar::TextDiff::configure()
            .timeout(Duration::from_millis(250))
            .diff_lines(disk, &local)
            .unified_diff()
            .header("file on disk", "editor buffer")
            .to_string();
        if diff.is_empty() {
            let id = self.current_buffer().id();
            self.current_buffer_mut().set_external_file_change(None);
            self.resolve_external_file_notification(id);
            self.set_notification_message(
                Severity::Success,
                Some("The editor buffer already matches the file on disk".to_string()),
            );
            return false;
        }
        const MAX_CONFLICT_DIFF_CHARS: usize = 16_384;
        let visible_diff = super::truncate_chars(&diff, MAX_CONFLICT_DIFF_CHARS);
        let truncation = if visible_diff.len() == diff.len() {
            ""
        } else {
            "\n… [diff truncated]"
        };
        let message = format!(
            "{file}\n\n{visible_diff}{truncation}\n\nOverwrite replaces the disk version. Keep edits preserves both versions; use :e! to discard your edits or :w <file> to save elsewhere."
        );
        self.release_current_dialog_callbacks(runtime).await;
        self.reviewed_disk_version = Some((self.current_buffer().id(), on_disk));
        self.current_dialog = Some(Box::new(
            super::Confirmation::new_actions(
                self,
                "File changed on disk",
                message,
                "Overwrite",
                "Keep edits",
                super::Action::OverwriteReviewedFile,
                super::Action::Print(
                    "Local edits kept; the file on disk was not changed".to_string(),
                ),
            )
            .destructive(),
        ));
        true
    }

    /// Reloads clean external edits and leaves dirty or deleted files explicitly conflicted.
    pub(super) async fn service_open_file_changes(
        &mut self,
        render_buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let watched = self
            .buffer_manager
            .iter()
            .filter(|buffer| !self.scratch_buffers.contains_key(&buffer.id()))
            .filter_map(|buffer| {
                buffer
                    .file
                    .as_ref()
                    .map(|path| (buffer.id(), PathBuf::from(path)))
            })
            .collect::<Vec<_>>();
        let mut changed = self.open_file_watcher.poll(&watched);
        for buffer in self.buffer_manager.iter() {
            if buffer.has_external_file_conflict()
                && !buffer.is_dirty()
                && buffer.external_file_change() != Some(ExternalFileChange::Deleted)
                && !changed.contains(&buffer.id())
            {
                changed.push(buffer.id());
            }
        }

        let mut needs_render = false;
        for id in changed {
            let Some(index) = self
                .buffer_manager
                .iter()
                .position(|buffer| buffer.id() == id)
            else {
                continue;
            };
            let change = match self.buffer_manager[index].detect_external_file_change() {
                Ok(change) => change,
                Err(error) => {
                    crate::log!(
                        "[editor] failed to inspect {:?} after a filesystem event: {error}",
                        self.buffer_manager[index].file
                    );
                    continue;
                }
            };

            let Some(change) = change else {
                needs_render |= self.buffer_manager[index].set_external_file_change(None);
                needs_render |= self.resolve_external_file_notification(id);
                continue;
            };
            if self.buffer_manager[index].is_dirty() || change == ExternalFileChange::Deleted {
                if self.buffer_manager[index].set_external_file_change(Some(change)) {
                    let path = self.buffer_manager[index].name().to_string();
                    self.publish_external_file_notification(id, &path, change);
                    self.plugin_registry
                        .notify(
                            runtime,
                            "file:external_change",
                            serde_json::json!({
                                "file": path,
                                "buffer_index": index,
                                "document_id": id,
                                "change": match change {
                                    ExternalFileChange::Modified => "modified",
                                    ExternalFileChange::Created => "created",
                                    ExternalFileChange::Deleted => "deleted",
                                },
                                "dirty": self.buffer_manager[index].is_dirty(),
                            }),
                        )
                        .await?;
                    needs_render = true;
                }
                continue;
            }

            if self.reload_changed_file(index, runtime).await? {
                self.resolve_external_file_notification(id);
                self.resolve_buffer_issues(id);
                needs_render = true;
            }
        }

        if needs_render {
            self.render(render_buffer)?;
        }
        Ok(())
    }

    async fn reload_changed_file(
        &mut self,
        index: usize,
        runtime: &mut Runtime,
    ) -> anyhow::Result<bool> {
        let (path, contents) = match self.buffer_manager[index].read_backing_file() {
            Ok(result) => result,
            Err(error) => {
                crate::log!(
                    "[editor] failed to reload {:?} after an external edit: {error}",
                    self.buffer_manager[index].file
                );
                return Ok(false);
            }
        };
        if self.buffer_manager[index].is_dirty() {
            return Ok(false);
        }

        let original = self.buffer_manager.active_index();
        let original_view = self.active_buffer_view();
        if index != original {
            self.select_buffer_for_edit(index);
        }
        let resume_insert_transaction = self.pause_edit_transaction();
        self.begin_transaction("reload externally changed file");
        self.replace_reloaded_contents(&contents);
        self.current_buffer_mut().file = Some(path.clone());
        self.commit_transaction(self.cursor_snapshot());
        self.current_buffer_mut().mark_saved();
        self.resume_insert_transaction(resume_insert_transaction);

        if index != original {
            self.restore_active_view(original_view);
        }
        self.notify_buffer_change(index, runtime).await?;
        self.plugin_registry
            .notify(
                runtime,
                "file:reloaded",
                serde_json::json!({
                    "file": path,
                    "buffer_index": index,
                    "document_id": self.buffer_manager[index].id(),
                    "external": true,
                }),
            )
            .await?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        buffer::{Buffer, ExternalFileChange},
        config::Config,
        editor::{Action, Editor, RenderBuffer},
        lsp::LspManager,
        plugin::Runtime,
        theme::{Style, Theme},
        undo::{TextPosition, TextRange},
    };

    use super::OpenFileWatcher;

    fn editor_with_buffers(buffers: Vec<Buffer>) -> Editor {
        let config = Config::default();
        let mut editor = Editor::test_with_size(
            Box::new(LspManager::new(config.lsp.clone())),
            /*width*/ 80,
            /*height*/ 24,
            config,
            Theme::default(),
            buffers,
        )
        .unwrap();
        editor.test_disable_terminal_output();
        editor
    }

    async fn poll_editor(editor: &mut Editor) {
        editor.open_file_watcher.force_poll();
        let mut frame = RenderBuffer::new(/*width*/ 80, /*height*/ 24, &Style::default());
        let mut runtime = Runtime::new();
        editor
            .service_open_file_changes(&mut frame, &mut runtime)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn blocked_registration_keeps_input_polling_and_shutdown_responsive() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("watched.rs");
        std::fs::write(&path, "before\n").unwrap();
        let buffer = Buffer::new(Some(path.to_string_lossy().into_owned()), "before\n".into());
        let mut editor = editor_with_buffers(vec![buffer]);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let worker = super::WatchWorker::spawn(move |_| {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        })
        .unwrap();
        let (_events_tx, events) = std::sync::mpsc::channel();
        editor.open_file_watcher.native = Some(super::NativeFileWatcher { worker, events });
        poll_editor(&mut editor).await;
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        editor
            .test_execute_production_action(Action::MoveRight)
            .await
            .unwrap();
        assert_eq!(editor.window().cx, 1);
        std::fs::write(&path, "outside\n").unwrap();
        poll_editor(&mut editor).await;
        assert_eq!(editor.current_buffer().contents(), "outside\n");
        // Drop must not join the blocked worker either.
        drop(editor);
        drop(release_tx);
    }

    #[test]
    fn worker_coalesces_pending_directory_sets() {
        let (seen_tx, seen_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let mut first = true;
        let worker = super::WatchWorker::spawn(move |paths| {
            seen_tx.send(paths).unwrap();
            if first {
                first = false;
                let _ = release_rx.recv();
            }
        })
        .unwrap();
        let paths = |name: &str| std::collections::HashSet::from([std::path::PathBuf::from(name)]);
        worker.submit(paths("first"));
        assert_eq!(
            seen_rx
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap(),
            paths("first")
        );
        worker.submit(paths("obsolete"));
        worker.submit(paths("latest"));
        release_tx.send(()).unwrap();
        assert_eq!(
            seen_rx
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap(),
            paths("latest")
        );
        worker.submit(std::collections::HashSet::new());
        assert!(seen_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn polling_detects_rewrites_deletions_and_recreation() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("watched.rs");
        std::fs::write(&path, "before\n").unwrap();
        let buffer = Buffer::new(Some(path.to_string_lossy().into_owned()), "before\n".into());
        let watched = [(buffer.id(), path.clone())];
        let mut watcher = OpenFileWatcher::default();

        assert!(watcher.poll(&watched).is_empty());
        std::fs::write(&path, "changed\n").unwrap();
        watcher.force_poll();
        assert_eq!(watcher.poll(&watched), [buffer.id()]);

        std::fs::remove_file(&path).unwrap();
        watcher.force_poll();
        assert_eq!(watcher.poll(&watched), [buffer.id()]);

        std::fs::write(&path, "restored\n").unwrap();
        watcher.force_poll();
        assert_eq!(watcher.poll(&watched), [buffer.id()]);
    }

    #[test]
    fn closing_a_buffer_stops_reporting_its_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("watched.rs");
        std::fs::write(&path, "before\n").unwrap();
        let buffer = Buffer::new(Some(path.to_string_lossy().into_owned()), "before\n".into());
        let mut watcher = OpenFileWatcher::default();

        assert!(watcher.poll(&[(buffer.id(), path.clone())]).is_empty());
        std::fs::write(path, "changed\n").unwrap();
        watcher.force_poll();
        assert!(watcher.poll(&[]).is_empty());
    }

    #[tokio::test]
    async fn external_edits_reload_clean_buffers_through_undoable_transactions() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("watched.rs");
        std::fs::write(&path, "before\n").unwrap();
        let source = Buffer::new(Some(path.to_string_lossy().into_owned()), "before\n".into());
        let mut editor = editor_with_buffers(vec![source]);

        poll_editor(&mut editor).await;
        std::fs::write(&path, "outside\n").unwrap();
        poll_editor(&mut editor).await;

        assert_eq!(editor.current_buffer().contents(), "outside\n");
        assert!(!editor.current_buffer().is_dirty());
        assert!(!editor.current_buffer().has_external_file_conflict());

        editor
            .test_execute_production_action(Action::Undo)
            .await
            .unwrap();
        assert_eq!(editor.current_buffer().contents(), "before\n");
        assert!(editor.current_buffer().is_dirty());
    }

    #[tokio::test]
    async fn external_edits_mark_dirty_buffers_without_touching_either_version() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("watched.rs");
        std::fs::write(&path, "before\n").unwrap();
        let source = Buffer::new(Some(path.to_string_lossy().into_owned()), "before\n".into());
        let mut editor = editor_with_buffers(vec![source]);

        poll_editor(&mut editor).await;
        editor.buffer_manager[0]
            .replace_range_raw(TextRange::insertion(TextPosition::new(0, 0)), "local ");
        std::fs::write(&path, "outside\n").unwrap();
        poll_editor(&mut editor).await;

        assert_eq!(editor.current_buffer().contents(), "local before\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "outside\n");
        assert_eq!(
            editor.current_buffer().external_file_change(),
            Some(ExternalFileChange::Modified)
        );
        assert!(editor.test_statusline_row().contains("[CONFLICT]"));
    }

    /// Opens the conflict dialog for `reviewed`, then changes the file before the answer.
    async fn overwrite_after(reviewed: Option<&str>, later: Option<&str>) -> (Editor, String) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("watched.rs");
        let put = |text: Option<&str>| match text {
            Some(text) => std::fs::write(&path, text).unwrap(),
            None => drop(std::fs::remove_file(&path)),
        };
        put(Some("before\n"));
        let source = Buffer::new(Some(path.to_string_lossy().into_owned()), "before\n".into());
        let mut editor = editor_with_buffers(vec![source]);
        editor.buffer_manager[0]
            .replace_range_raw(TextRange::insertion(TextPosition::new(0, 0)), "local ");
        put(reviewed);
        editor
            .test_execute_production_action(Action::CompareFileOnDisk)
            .await
            .unwrap();
        assert!(editor.current_dialog.take().is_some());
        put(later);
        editor
            .test_execute_production_action(Action::OverwriteReviewedFile)
            .await
            .unwrap();
        let disk = std::fs::read_to_string(&path).unwrap_or_else(|_| "[none]".into());
        (editor, disk)
    }

    #[tokio::test]
    async fn overwrite_replaces_the_version_that_the_dialog_showed() {
        for reviewed in [Some("outside\n"), None] {
            let (editor, disk) = overwrite_after(reviewed, reviewed).await;
            assert_eq!(disk, "local before\n");
            assert!(!editor.current_buffer().is_dirty());
            assert!(!editor.current_buffer().has_external_file_conflict());
            assert!(editor.current_dialog.is_none());
        }
    }

    #[tokio::test]
    async fn overwrite_shows_a_newer_version_instead_of_replacing_it() {
        for (reviewed, later, expected) in [
            (Some("outside\n"), Some("newer\n"), "newer\n"),
            (Some("outside\n"), None, "[none]"),
            (None, Some("newer\n"), "newer\n"),
        ] {
            let (editor, disk) = overwrite_after(reviewed, later).await;
            assert_eq!(disk, expected);
            assert!(editor.current_buffer().is_dirty());
            assert!(editor.current_buffer().has_external_file_conflict());
            assert!(editor.current_dialog.is_some(), "{reviewed:?} -> {later:?}");
        }
    }

    #[tokio::test]
    async fn a_file_name_that_cannot_be_resolved_is_only_an_error() {
        let mut editor = editor_with_buffers(vec![Buffer::new(None, "text\n".into())]);
        editor.buffer_manager[0]
            .replace_range_raw(TextRange::insertion(TextPosition::new(0, 0)), "new ");
        for action in [
            Action::SaveAs("~someone/x".into()),
            Action::ForceSaveAs("~someone/x".into()),
        ] {
            editor.test_execute_production_action(action).await.unwrap();
            assert!(editor.current_buffer().is_dirty());
            assert!(editor.current_buffer().file.is_none());
            assert!(editor
                .last_error
                .as_deref()
                .is_some_and(|message| message.contains("unsupported home path")));
        }
    }

    #[tokio::test]
    async fn deleted_clean_files_remain_open_with_a_distinct_conflict_marker() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("watched.rs");
        std::fs::write(&path, "before\n").unwrap();
        let source = Buffer::new(Some(path.to_string_lossy().into_owned()), "before\n".into());
        let mut editor = editor_with_buffers(vec![source]);

        poll_editor(&mut editor).await;
        std::fs::remove_file(&path).unwrap();
        poll_editor(&mut editor).await;

        assert_eq!(editor.current_buffer().contents(), "before\n");
        assert!(!editor.current_buffer().is_dirty());
        assert_eq!(
            editor.current_buffer().external_file_change(),
            Some(ExternalFileChange::Deleted)
        );
        assert!(editor.test_statusline_row().contains("[DELETED]"));
    }

    #[tokio::test]
    async fn recreating_an_unchanged_file_resolves_its_deletion_notification() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("watched.rs");
        std::fs::write(&path, "before\n").unwrap();
        let source = Buffer::new(Some(path.to_string_lossy().into_owned()), "before\n".into());
        let id = source.id();
        let mut editor = editor_with_buffers(vec![source]);

        poll_editor(&mut editor).await;
        std::fs::remove_file(&path).unwrap();
        poll_editor(&mut editor).await;

        let notification_id = *editor.external_file_notifications.get(&id).unwrap();
        assert!(editor
            .notifications()
            .get(notification_id)
            .unwrap()
            .is_active(std::time::Instant::now()));

        std::fs::write(&path, "before\n").unwrap();
        poll_editor(&mut editor).await;

        assert_eq!(editor.current_buffer().contents(), "before\n");
        assert!(!editor.current_buffer().has_external_file_conflict());
        assert!(!editor.external_file_notifications.contains_key(&id));
        assert!(!editor
            .notifications()
            .get(notification_id)
            .unwrap()
            .is_active(std::time::Instant::now()));
        assert_eq!(
            editor
                .notifications()
                .counts(std::time::Instant::now())
                .needs_acknowledgment,
            0
        );
    }

    #[tokio::test]
    async fn newly_created_files_reload_pristine_missing_file_buffers() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("created.rs");
        let source = Buffer::load_or_create(Some(path.to_string_lossy().into_owned()))
            .await
            .unwrap();
        let mut editor = editor_with_buffers(vec![source]);

        poll_editor(&mut editor).await;
        std::fs::write(&path, "created outside\n").unwrap();
        poll_editor(&mut editor).await;

        assert_eq!(editor.current_buffer().contents(), "created outside\n");
        assert!(!editor.current_buffer().is_dirty());
        assert!(!editor.current_buffer().has_external_file_conflict());
    }

    #[tokio::test]
    async fn background_buffer_reloads_do_not_change_focus_or_active_cursor() {
        let directory = tempfile::tempdir().unwrap();
        let first = directory.path().join("first.rs");
        let second = directory.path().join("second.rs");
        std::fs::write(&first, "first\n").unwrap();
        std::fs::write(&second, "second\n").unwrap();
        let mut editor = editor_with_buffers(vec![
            Buffer::new(Some(first.to_string_lossy().into_owned()), "first\n".into()),
            Buffer::new(
                Some(second.to_string_lossy().into_owned()),
                "second\n".into(),
            ),
        ]);
        let active_id = editor.current_buffer().id();
        editor.window_mut().cx = 2;

        poll_editor(&mut editor).await;
        std::fs::write(&second, "outside\n").unwrap();
        poll_editor(&mut editor).await;

        assert_eq!(editor.current_buffer().id(), active_id);
        assert_eq!(editor.window().cx, 2);
        assert_eq!(editor.buffer_manager[1].contents(), "outside\n");
        assert!(!editor.buffer_manager[1].is_dirty());
    }

    #[tokio::test]
    async fn restoring_the_original_disk_contents_clears_a_conflict() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("watched.rs");
        std::fs::write(&path, "before\n").unwrap();
        let source = Buffer::new(Some(path.to_string_lossy().into_owned()), "before\n".into());
        let mut editor = editor_with_buffers(vec![source]);

        poll_editor(&mut editor).await;
        editor.buffer_manager[0]
            .replace_range_raw(TextRange::insertion(TextPosition::new(0, 0)), "local ");
        std::fs::write(&path, "outside\n").unwrap();
        poll_editor(&mut editor).await;
        assert!(editor.current_buffer().has_external_file_conflict());

        std::fs::write(&path, "before\n").unwrap();
        poll_editor(&mut editor).await;

        assert_eq!(editor.current_buffer().contents(), "local before\n");
        assert!(!editor.current_buffer().has_external_file_conflict());
    }
}
