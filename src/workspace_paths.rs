//! Shared, ignore-aware workspace discovery and bounded fuzzy tree projections.
//!
//! Blocking directory traversal remains on background workers. Neo-tree reuses a
//! bounded path index across queries and receives only ranked matches plus ancestors,
//! keeping filesystem breadth outside the Husk instruction budget.

use std::{
    cmp::Ordering,
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering as AtomicOrdering},
        mpsc::{self, SyncSender},
        Arc,
    },
    time::{Duration, Instant},
};

use anyhow::Context;
use fuzzy_matcher::{skim::SkimMatcherV2, FuzzyMatcher};
use ignore::{DirEntry, WalkBuilder, WalkState};
use once_cell::sync::OnceCell;
use serde::Serialize;

use crate::{local_walk, utils::git_stays_local};

const MAX_INDEXED_PATHS: usize = 100_000;
const MAX_TREE_SEARCH_MATCHES: usize = 48;
const FILENAME_MATCH_BONUS: i64 = 120;
const EXACT_NAME_BONUS: i64 = 800;
const PREFIX_NAME_BONUS: i64 = 240;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct WorkspacePath {
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) kind: &'static str,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct WorkspacePathOptions {
    pub(crate) hidden: bool,
    pub(crate) ignored: bool,
    pub(crate) directories: bool,
    pub(crate) max_entries: Option<usize>,
}

#[derive(Clone, Debug)]
struct WorkspacePathIndex {
    entries: Vec<WorkspacePath>,
    truncated: bool,
}

#[derive(Clone, Debug, Serialize)]
struct SearchChildren {
    path: String,
    entries: Vec<WorkspacePath>,
    truncated: bool,
}

#[derive(Clone, Debug, Serialize)]
struct SearchMatch {
    path: String,
    ranges: Vec<[usize; 2]>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct WorkspacePathSearch {
    query: String,
    directories_only: bool,
    children: Vec<SearchChildren>,
    expanded: Vec<String>,
    matches: Vec<SearchMatch>,
    total: usize,
    truncated: bool,
    error: Option<String>,
}

/// Keeps the most recent tree root for this editor. Each change of root or
/// invalidation detaches the old slot, including any walk still in progress.
#[derive(Default)]
pub(crate) struct TreePathCache(Option<Arc<TreePaths>>);

pub(crate) struct TreePaths {
    root: PathBuf,
    index: OnceCell<WorkspacePathIndex>,
}

impl TreePathCache {
    pub(crate) fn for_root(&mut self, path: &Path) -> Arc<TreePaths> {
        let root = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        if let Some(paths) = &self.0 {
            if paths.root == root {
                return Arc::clone(paths);
            }
        }
        let paths = Arc::new(TreePaths {
            root,
            index: OnceCell::new(),
        });
        self.invalidate();
        self.0 = Some(Arc::clone(&paths));
        paths
    }

    pub(crate) fn invalidate(&mut self) {
        if let Some(retired) = self.0.take() {
            // A populated slot can own 100,000 names and paths.
            rayon::spawn(move || drop(retired));
        }
    }

    pub(crate) fn file_saved(&mut self, path: &Path) {
        let Some(paths) = &self.0 else {
            return;
        };
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        if let (Some(index), Ok(relative)) = (paths.index.get(), path.strip_prefix(&paths.root)) {
            let name = display_path(relative);
            if !is_ignore_file(&path)
                && index
                    .entries
                    .binary_search_by(|p| p.path.cmp(&name))
                    .is_ok_and(|i| index.entries[i].kind == "file")
            {
                return;
            }
        }
        self.invalidate();
    }
}

pub(crate) fn is_ignore_file(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|name| name.to_str()),
        Some(".gitignore" | ".ignore" | "exclude")
    )
}

pub(crate) fn display_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

impl WorkspacePath {
    fn from_entry(entry: &DirEntry, relative: &Path, kind: &'static str) -> Self {
        Self {
            name: entry.file_name().to_string_lossy().into_owned(),
            path: display_path(relative),
            kind,
        }
    }
}

pub(crate) fn discover_workspace_paths(
    root: &Path,
    options: WorkspacePathOptions,
) -> anyhow::Result<(Vec<WorkspacePath>, bool)> {
    let builder = workspace_walker(root, options);

    let mut entries = Vec::new();
    let mut truncated = false;
    for result in local_walk::walk(builder, root, !options.ignored, not_vcs_metadata) {
        let entry = match result {
            Err(error) if skip_walk_error(&error, root) => continue,
            result => result.with_context(|| format!("failed to walk {}", root.display()))?,
        };
        if entry.depth() == 0 {
            continue;
        }
        let Some(kind) = entry_kind(&entry) else {
            continue;
        };
        if kind == "directory" && !options.directories {
            continue;
        }
        if options
            .max_entries
            .is_some_and(|limit| entries.len() >= limit)
        {
            truncated = true;
            break;
        }
        let relative = entry.path().strip_prefix(root).with_context(|| {
            format!(
                "failed to make {} relative to {}",
                entry.path().display(),
                root.display()
            )
        })?;
        entries.push(WorkspacePath::from_entry(&entry, relative, kind));
    }
    entries.sort_unstable_by(|left, right| left.path.cmp(&right.path));
    Ok((entries, truncated))
}

/// A folder that can't be read, or that is gone meanwhile, must not hide all the others.
/// Only the root itself decides whether the walk works at all.
fn skip_walk_error(error: &ignore::Error, root: &Path) -> bool {
    let skip = match error {
        // The sequential walk only tells the path.
        ignore::Error::WithPath { path, err } if err.depth().is_none() => path != root,
        error => error.depth().is_some_and(|depth| depth > 0),
    };
    if skip {
        crate::log!("[workspace-paths] skipped: {error}");
    }
    skip
}

fn workspace_walker(root: &Path, options: WorkspacePathOptions) -> WalkBuilder {
    let honor_ignores = !options.ignored;
    let mut builder = WalkBuilder::new(root);
    builder
        .hidden(!options.hidden)
        .ignore(honor_ignores)
        .git_ignore(honor_ignores)
        .git_global(honor_ignores)
        .follow_links(false);
    builder
}

/// Publishes all eligible files in bounded batches without waiting for a final sort.
///
/// Uses the same policy as tree discovery, but never applies its path-count cap.
/// Ordering is intentionally unspecified; consumers rank by path rather than arrival
/// order. Returning `false` from `publish`, or setting `cancelled`, stops the walk.
/// The caller runs this on a worker: joining walkers must never block the UI.
pub(crate) fn stream_workspace_files(
    root: &Path,
    hidden: bool,
    ignored: bool,
    cancelled: &AtomicBool,
    mut publish: impl FnMut(Vec<WorkspacePath>) -> bool,
) -> anyhow::Result<bool> {
    let mut builder = workspace_walker(
        root,
        WorkspacePathOptions {
            hidden,
            ignored,
            directories: false,
            max_entries: None,
        },
    );
    let excludes = !ignored && git_stays_local(root);
    builder
        .git_exclude(excludes)
        .filter_entry(move |entry| {
            not_vcs_metadata(entry) && (!excludes || local_walk::enters(entry))
        })
        .threads(
            std::thread::available_parallelism()
                .map_or(2, usize::from)
                .min(8),
        );
    let walker = builder.build_parallel();
    let (sender, receiver) = mpsc::sync_channel(8);
    std::thread::scope(|scope| {
        let worker = scope.spawn(move || {
            walker.run(|| {
                let mut batch = DiscoveryBatch {
                    sender: sender.clone(),
                    entries: Vec::new(),
                    last_sent: Instant::now(),
                    cancelled,
                };
                Box::new(move |result| {
                    if cancelled.load(AtomicOrdering::Relaxed) {
                        return WalkState::Quit;
                    }
                    let entry = match result {
                        Ok(entry) => entry,
                        Err(error) if skip_walk_error(&error, root) => return WalkState::Continue,
                        Err(error) => {
                            let _ = batch.sender.send(Err(error.to_string()));
                            cancelled.store(true, AtomicOrdering::Relaxed);
                            return WalkState::Quit;
                        }
                    };
                    if entry.depth() > 0 && entry_kind(&entry) == Some("file") {
                        if let Ok(relative) = entry.path().strip_prefix(root) {
                            batch
                                .entries
                                .push(WorkspacePath::from_entry(&entry, relative, "file"));
                        }
                    }
                    if batch.entries.len() >= 512
                        || batch.last_sent.elapsed() >= Duration::from_millis(25)
                    {
                        batch.flush();
                    }
                    WalkState::Continue
                })
            });
        });
        let mut error = None;
        for message in &receiver {
            match message {
                Ok(entries) => {
                    // A walker error can be queued behind successful batches.
                    // Drain those batches so cancellation cannot hide the error.
                    if cancelled.load(AtomicOrdering::Relaxed) {
                        continue;
                    }
                    if !publish(entries) {
                        cancelled.store(true, AtomicOrdering::Relaxed);
                        break;
                    }
                }
                Err(reason) => {
                    error = Some(reason);
                    cancelled.store(true, AtomicOrdering::Relaxed);
                    break;
                }
            }
        }
        // Disconnect before joining, releasing producers blocked on a full queue.
        drop(receiver);
        worker
            .join()
            .map_err(|_| anyhow::anyhow!("file discovery worker panicked"))?;
        if let Some(error) = error {
            anyhow::bail!(error);
        }
        Ok(!cancelled.load(AtomicOrdering::Relaxed))
    })
}

struct DiscoveryBatch<'a> {
    sender: SyncSender<Result<Vec<WorkspacePath>, String>>,
    entries: Vec<WorkspacePath>,
    last_sent: Instant,
    cancelled: &'a AtomicBool,
}

impl DiscoveryBatch<'_> {
    fn flush(&mut self) {
        if !self.entries.is_empty()
            && !self.cancelled.load(AtomicOrdering::Relaxed)
            && self
                .sender
                .send(Ok(std::mem::take(&mut self.entries)))
                .is_err()
        {
            self.cancelled.store(true, AtomicOrdering::Relaxed);
        }
        self.last_sent = Instant::now();
    }
}

impl Drop for DiscoveryBatch<'_> {
    fn drop(&mut self) {
        self.flush();
    }
}

fn entry_kind(entry: &DirEntry) -> Option<&'static str> {
    let kind = entry.file_type()?;
    if kind.is_file() {
        Some("file")
    } else if kind.is_dir() {
        Some("directory")
    } else if kind.is_symlink() {
        let target = std::fs::metadata(entry.path()).ok()?;
        if target.is_dir() {
            Some("directory")
        } else {
            target.is_file().then_some("file")
        }
    } else {
        None
    }
}

fn not_vcs_metadata(entry: &DirEntry) -> bool {
    entry.depth() == 0 || !matches!(entry.file_name().to_str(), Some(".git" | ".bare"))
}

impl TreePaths {
    fn index(&self) -> anyhow::Result<&WorkspacePathIndex> {
        self.index.get_or_try_init(|| {
            let (entries, truncated) = discover_workspace_paths(
                &self.root,
                WorkspacePathOptions {
                    hidden: true,
                    ignored: false,
                    directories: true,
                    max_entries: Some(MAX_INDEXED_PATHS),
                },
            )?;
            Ok(WorkspacePathIndex { entries, truncated })
        })
    }

    pub(crate) fn search(&self, query: &str, directories_only: bool) -> WorkspacePathSearch {
        let mut response = WorkspacePathSearch {
            query: query.to_string(),
            directories_only,
            children: Vec::new(),
            expanded: vec![".".to_string()],
            matches: Vec::new(),
            total: 0,
            truncated: false,
            error: None,
        };
        if query.trim().is_empty() {
            return response;
        }
        let index = match self.index() {
            Ok(index) => index,
            Err(error) => {
                response.error = Some(error.to_string());
                return response;
            }
        };
        let matcher = SkimMatcherV2::default().smart_case();
        let tokens = query.split_whitespace().collect::<Vec<_>>();
        let mut ranked = index
            .entries
            .iter()
            .filter(|entry| !directories_only || entry.kind == "directory")
            .filter_map(|entry| search_score(&matcher, entry, &tokens).map(|score| (entry, score)))
            .collect::<Vec<_>>();
        ranked.sort_unstable_by(|(left, left_score), (right, right_score)| {
            right_score
                .cmp(left_score)
                .then_with(|| left.path.len().cmp(&right.path.len()))
                .then_with(|| left.path.cmp(&right.path))
        });
        response.total = ranked.len();
        response.truncated = index.truncated || ranked.len() > MAX_TREE_SEARCH_MATCHES;
        ranked.truncate(MAX_TREE_SEARCH_MATCHES);

        let mut children: BTreeMap<String, HashMap<String, (WorkspacePath, i64)>> = BTreeMap::new();
        for (entry, score) in ranked {
            let full_path = format!("./{}", entry.path);
            response.matches.push(SearchMatch {
                path: full_path.clone(),
                ranges: filename_match_ranges(&matcher, &entry.name, &tokens),
            });
            let parts = entry.path.split('/').collect::<Vec<_>>();
            let mut parent = ".".to_string();
            for (index, name) in parts.iter().enumerate() {
                let path = if parent == "." {
                    format!("./{name}")
                } else {
                    format!("{parent}/{name}")
                };
                let kind = if index + 1 == parts.len() {
                    entry.kind
                } else {
                    "directory"
                };
                let candidate = WorkspacePath {
                    name: (*name).to_string(),
                    path: path.clone(),
                    kind,
                };
                children
                    .entry(parent.clone())
                    .or_default()
                    .entry(path.clone())
                    .and_modify(|(_, existing_score)| {
                        *existing_score = (*existing_score).max(score)
                    })
                    .or_insert((candidate, score));
                if index + 1 < parts.len() && !response.expanded.contains(&path) {
                    response.expanded.push(path.clone());
                }
                parent = path;
            }
        }
        response.children = children
            .into_iter()
            .map(|(path, entries)| {
                let mut entries = entries.into_values().collect::<Vec<_>>();
                entries.sort_unstable_by(|(left, left_score), (right, right_score)| {
                    right_score
                        .cmp(left_score)
                        .then_with(|| match (left.kind, right.kind) {
                            ("directory", "file") => Ordering::Less,
                            ("file", "directory") => Ordering::Greater,
                            _ => left.name.to_lowercase().cmp(&right.name.to_lowercase()),
                        })
                });
                SearchChildren {
                    path,
                    entries: entries.into_iter().map(|(entry, _)| entry).collect(),
                    truncated: false,
                }
            })
            .collect();
        response
    }
}

fn search_score(matcher: &SkimMatcherV2, entry: &WorkspacePath, tokens: &[&str]) -> Option<i64> {
    let mut score = 0i64;
    for token in tokens {
        let path_score = matcher.fuzzy_match(&entry.path, token)?;
        score = score.saturating_add(path_score);
        if let Some(name_score) = matcher.fuzzy_match(&entry.name, token) {
            score = score
                .saturating_add(name_score)
                .saturating_add(FILENAME_MATCH_BONUS);
            if entry.name.eq_ignore_ascii_case(token) {
                score = score.saturating_add(EXACT_NAME_BONUS);
            } else if entry.name.to_lowercase().starts_with(&token.to_lowercase()) {
                score = score.saturating_add(PREFIX_NAME_BONUS);
            }
        }
    }
    Some(score)
}

fn filename_match_ranges(matcher: &SkimMatcherV2, name: &str, tokens: &[&str]) -> Vec<[usize; 2]> {
    let mut indices = tokens
        .iter()
        .filter_map(|token| matcher.fuzzy_indices(name, token))
        .flat_map(|(_, indices)| indices)
        .collect::<Vec<_>>();
    indices.sort_unstable();
    indices.dedup();
    let mut ranges: Vec<[usize; 2]> = Vec::new();
    for index in indices {
        if let Some(previous) = ranges.last_mut() {
            if previous[1] == index {
                previous[1] += 1;
                continue;
            }
        }
        ranges.push([index, index + 1]);
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_file_discovery_preserves_serial_file_set() {
        let root = tempfile::tempdir().unwrap();
        for directory in [".git", ".bare", ".hidden", "nested", "ignored"] {
            std::fs::create_dir(root.path().join(directory)).unwrap();
        }
        std::fs::write(root.path().join(".gitignore"), "ignored/\n*.tmp\n").unwrap();
        std::fs::write(root.path().join("nested/.gitignore"), "!keep.tmp\n").unwrap();
        for file in [
            "file.py",
            "é space.py",
            ".hidden/file.py",
            "ignored/file.py",
            "nested/drop.tmp",
            "nested/keep.tmp",
            ".git/config",
            ".bare/config",
        ] {
            std::fs::write(root.path().join(file), "").unwrap();
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.path().join("file.py"), root.path().join("linked.py"))
                .unwrap();
            std::os::unix::fs::symlink(root.path(), root.path().join("loop")).unwrap();
        }
        for (hidden, ignored) in [(false, false), (true, false), (true, true)] {
            let (expected, _) = discover_workspace_paths(
                root.path(),
                WorkspacePathOptions {
                    hidden,
                    ignored,
                    directories: false,
                    max_entries: None,
                },
            )
            .unwrap();
            let mut actual = Vec::new();
            assert!(stream_workspace_files(
                root.path(),
                hidden,
                ignored,
                &AtomicBool::new(false),
                |batch| {
                    actual.extend(batch);
                    true
                }
            )
            .unwrap());
            actual.sort_unstable_by(|left, right| left.path.cmp(&right.path));
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn streaming_can_be_cancelled_after_the_first_bounded_batch() {
        let root = tempfile::tempdir().unwrap();
        for index in 0..1200 {
            std::fs::write(root.path().join(format!("file-{index}.py")), "").unwrap();
        }
        let mut received = 0;
        let completed = stream_workspace_files(
            root.path(),
            false,
            false,
            &AtomicBool::new(false),
            |batch| {
                assert!(!batch.is_empty());
                assert!(batch.len() <= 512);
                received += batch.len();
                false
            },
        )
        .unwrap();
        assert!(!completed);
        assert!(received > 0 && received < 1200);
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_folder_hides_only_its_own_files() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        for folder in 0..30 {
            let folder = root.path().join(format!("folder-{folder:02}"));
            std::fs::create_dir(&folder).unwrap();
            std::fs::write(folder.join("file"), "").unwrap();
        }
        let closed = root.path().join("folder-10");
        let set_mode = |mode| {
            std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        set_mode(0o000);
        if std::fs::read_dir(&closed).is_ok() {
            return; // Root can read everything.
        }

        let mut streamed = Vec::new();
        let complete = stream_workspace_files(
            root.path(),
            false,
            false,
            &AtomicBool::new(false),
            |batch| {
                streamed.extend(batch);
                true
            },
        );
        let listed = discover_workspace_paths(
            root.path(),
            WorkspacePathOptions {
                hidden: false,
                ignored: false,
                directories: false,
                max_entries: None,
            },
        );
        set_mode(0o755);

        assert!(complete.unwrap());
        assert_eq!(streamed.len(), 29);
        assert_eq!(listed.unwrap().0.len(), 29);
    }

    #[test]
    fn parallel_discovery_reports_missing_roots() {
        let root = tempfile::tempdir().unwrap();
        assert!(stream_workspace_files(
            &root.path().join("missing"),
            false,
            false,
            &AtomicBool::new(false),
            |_| true
        )
        .is_err());
    }

    #[test]
    fn discovers_hidden_paths_but_excludes_git_metadata_and_ignored_entries() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join(".github/workflows")).unwrap();
        std::fs::create_dir_all(root.path().join(".git/objects")).unwrap();
        std::fs::create_dir_all(root.path().join("target/debug")).unwrap();
        std::fs::write(root.path().join(".gitignore"), "target/\n").unwrap();
        std::fs::write(root.path().join(".github/workflows/build.yml"), "").unwrap();
        std::fs::write(root.path().join(".git/objects/secret"), "").unwrap();
        std::fs::write(root.path().join("target/debug/generated"), "").unwrap();

        let (entries, truncated) = discover_workspace_paths(
            root.path(),
            WorkspacePathOptions {
                hidden: true,
                ignored: false,
                directories: true,
                max_entries: None,
            },
        )
        .unwrap();

        assert!(!truncated);
        assert!(entries
            .iter()
            .any(|entry| entry.path == ".github/workflows/build.yml"));
        assert!(!entries.iter().any(|entry| entry.path.starts_with(".git/")));
        assert!(!entries
            .iter()
            .any(|entry| entry.path.starts_with("target/")));
    }

    #[test]
    fn searches_multiple_full_path_words_and_preserves_ancestors() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("src/ui")).unwrap();
        std::fs::write(root.path().join("src/ui/file_picker.rs"), "").unwrap();

        let result = TreePathCache::default()
            .for_root(root.path())
            .search("ui pick", false);

        assert_eq!(result.total, 1);
        assert_eq!(result.matches[0].path, "./src/ui/file_picker.rs");
        assert_eq!(result.expanded, [".", "./src", "./src/ui"]);
        assert_eq!(result.children.len(), 3);
        assert!(!result.matches[0].ranges.is_empty());
    }

    #[test]
    fn directory_only_search_excludes_matching_files() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("picker/components")).unwrap();
        std::fs::write(root.path().join("picker.rs"), "").unwrap();

        let result = TreePathCache::default()
            .for_root(root.path())
            .search("picker", true);

        assert!(result
            .matches
            .iter()
            .all(|entry| entry.path != "./picker.rs"));
        assert!(result.matches.iter().any(|entry| entry.path == "./picker"));
    }

    #[test]
    fn search_reaches_entries_beyond_directory_listing_limit() {
        let root = tempfile::tempdir().unwrap();
        for index in 0..220 {
            std::fs::write(root.path().join(format!("entry-{index:03}.rs")), "").unwrap();
        }
        std::fs::write(root.path().join("needle-file.rs"), "").unwrap();

        let result = TreePathCache::default()
            .for_root(root.path())
            .search("needle", false);

        assert_eq!(result.matches[0].path, "./needle-file.rs");
        assert!(result.children[0]
            .entries
            .iter()
            .any(|entry| entry.path == "./needle-file.rs"));
    }

    #[test]
    fn exact_filename_matches_outrank_matches_in_parent_directories() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("needle/nested")).unwrap();
        std::fs::write(root.path().join("needle/nested/other.rs"), "").unwrap();
        std::fs::write(root.path().join("needle.rs"), "").unwrap();

        let result = TreePathCache::default()
            .for_root(root.path())
            .search("needle.rs", false);

        assert_eq!(result.matches[0].path, "./needle.rs");
    }

    #[test]
    fn bounded_search_projection_reports_the_complete_match_count() {
        let root = tempfile::tempdir().unwrap();
        for index in 0..80 {
            std::fs::write(root.path().join(format!("match-{index:03}.rs")), "").unwrap();
        }

        let result = TreePathCache::default()
            .for_root(root.path())
            .search("match", false);

        assert_eq!(result.total, 80);
        assert_eq!(result.matches.len(), MAX_TREE_SEARCH_MATCHES);
        assert!(result.truncated);
    }

    #[test]
    fn unicode_filename_highlights_use_character_offsets() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("世picker.rs"), "").unwrap();

        let result = TreePathCache::default()
            .for_root(root.path())
            .search("pick", false);

        assert_eq!(result.matches[0].ranges, [[1, 5]]);
    }

    #[test]
    fn late_workers_and_other_editors_cannot_repopulate_the_active_tree() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("workspace");
        let mut cache = TreePathCache::default();
        let worker = cache.for_root(&root);
        let other = TreePathCache::default().for_root(&root);
        assert!(worker.search("new", false).error.is_some());
        std::fs::create_dir(&root).unwrap();
        cache.invalidate();
        assert!(worker.search("new", false).error.is_none());
        assert_eq!(other.search("new", false).total, 0);

        let path = root.join("new.rs");
        std::fs::write(&path, "").unwrap();
        let current = cache.for_root(&root);
        assert_eq!(current.search("new", false).total, 1);
        assert_eq!(worker.search("new", false).total, 0);
        assert_eq!(other.search("new", false).total, 0);
        cache.file_saved(&path);
        assert!(Arc::ptr_eq(&cache.for_root(&root), &current));
        cache.file_saved(&root.join(".gitignore"));
        assert!(!Arc::ptr_eq(&cache.for_root(&root), &current));
    }
}
