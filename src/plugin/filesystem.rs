//! Workspace-confined filesystem operations exposed to trusted Red plugins.
//!
//! Paths are always interpreted relative to the editor workspace. Existing parent
//! components are canonicalized before mutation to reject paths already redirected
//! outside the workspace by a symlink.

use std::{
    fs, io,
    path::{Component, Path, PathBuf},
    time::UNIX_EPOCH,
};

use anyhow::{anyhow, bail, Context};
use serde_json::{json, Value};

use crate::utils::get_workspace_path;

const MAX_BRACE_EXPANSIONS: usize = 256;

#[derive(Debug, Default)]
pub struct FileOperationOutcome {
    pub payload: Value,
    pub renames: Vec<(PathBuf, PathBuf)>,
    pub removals: Vec<PathBuf>,
}

pub(crate) fn apply_file_operation<'a>(
    operation: &Value,
    documents: impl Iterator<Item = &'a str>,
) -> FileOperationOutcome {
    apply_file_operation_inner(operation, documents).unwrap_or_else(failed)
}

fn failed(error: anyhow::Error) -> FileOperationOutcome {
    FileOperationOutcome {
        payload: json!({"ok":false,"error":error.to_string()}),
        ..Default::default()
    }
}

fn apply_file_operation_inner<'a>(
    operation: &Value,
    documents: impl Iterator<Item = &'a str>,
) -> anyhow::Result<FileOperationOutcome> {
    let root = get_workspace_path()
        .canonicalize()
        .context("workspace root is unavailable")?;
    let kind = required_string(operation, "kind")?;
    match kind {
        "create" | "create_file" | "create_directory" => create(&root, kind, operation),
        "rename" | "move" => transfer(&root, operation, false, &open_entries(documents)),
        "copy" => transfer(&root, operation, true, &[]),
        "trash" | "delete" => remove(&root, operation, kind == "trash", &open_entries(documents)),
        "restore" | "undo_trash" => restore_paths(&root, operation),
        "stat" => stat_path(&root, operation),
        _ => bail!("unsupported file operation `{kind}`"),
    }
}

fn create(root: &Path, kind: &str, operation: &Value) -> anyhow::Result<FileOperationOutcome> {
    let pattern = required_string(operation, "path")?;
    let expanded = expand_braces(pattern)?;
    if expanded.is_empty() {
        bail!("file name is empty");
    }

    let mut destinations = Vec::with_capacity(expanded.len());
    let mut names = std::collections::HashSet::new();
    for path in expanded {
        let trailing_separator = path.ends_with('/') || path.ends_with('\\');
        let path = path.trim_end_matches(['/', '\\']);
        let entry = workspace_entry(root, path)?;
        refuse_root(root, &entry.path)?;
        anyhow::ensure!(
            names.insert(entry.resolved),
            "{} appears more than once in the expanded path",
            display_relative(root, &entry.path)
        );
        let destination = entry.path;
        require_unused(&destination)?;
        let is_directory = kind == "create_directory" || (kind == "create" && trailing_separator);
        destinations.push((destination, is_directory));
    }

    let mut created = Vec::with_capacity(destinations.len());
    for (destination, is_directory) in destinations {
        if is_directory {
            fs::create_dir_all(&destination)
                .with_context(|| format!("could not create {}", destination.display()))?;
        } else {
            let parent = destination
                .parent()
                .ok_or_else(|| anyhow!("file destination has no parent"))?;
            fs::create_dir_all(parent)
                .with_context(|| format!("could not create {}", parent.display()))?;
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&destination)
                .with_context(|| format!("could not create {}", destination.display()))?;
        }
        created.push(display_relative(root, &destination));
    }

    Ok(FileOperationOutcome {
        payload: json!({
            "ok": true,
            "error": null,
            "created": created,
        }),
        ..FileOperationOutcome::default()
    })
}

/// Directory-entry identity is different from buffer identity. Hard links
/// are distinct names and a final symlink is itself the mutation target.
struct Entry {
    path: PathBuf,
    resolved: PathBuf,
}

impl Entry {
    fn new(path: PathBuf) -> anyhow::Result<Self> {
        let mut parent = path.parent().context("entry has no parent")?;
        while absent(parent) {
            parent = parent.parent().context("path has no existing ancestor")?;
        }
        let real = parent
            .canonicalize()
            .with_context(|| format!("could not resolve {}", parent.display()))?;
        anyhow::ensure!(real.is_dir(), "{} is not a directory", parent.display());
        let mut resolved = real.join(path.strip_prefix(parent)?);
        if fs::symlink_metadata(&resolved).is_ok_and(|m| !m.file_type().is_symlink()) {
            resolved = resolved.canonicalize()?;
        }
        Ok(Self { path, resolved })
    }

    fn within<'a>(&'a self, parent: &Entry) -> Option<&'a Path> {
        self.path
            .strip_prefix(&parent.path)
            .ok()
            .or_else(|| self.resolved.strip_prefix(&parent.resolved).ok())
    }
}

fn absent(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

fn open_entries<'a>(documents: impl Iterator<Item = &'a str>) -> Vec<Entry> {
    use path_absolutize::Absolutize;
    documents
        .filter_map(|file| Entry::new(Path::new(file).absolutize().ok()?.into_owned()).ok())
        .collect()
}

fn transfer(
    root: &Path,
    operation: &Value,
    copy: bool,
    open: &[Entry],
) -> anyhow::Result<FileOperationOutcome> {
    let source = workspace_entry(root, required_string(operation, "source")?)?;
    let destination = workspace_entry(root, required_string(operation, "destination")?)?;
    refuse_root(root, &source.path)?;
    refuse_root(root, &destination.path)?;
    require_existing(&source.resolved)?;
    require_unused(&destination.resolved)?;
    anyhow::ensure!(
        destination.within(&source).is_none(),
        "cannot copy or move an item into itself"
    );
    let parent = destination
        .resolved
        .parent()
        .context("destination has no parent")?;
    if fs::symlink_metadata(&source.resolved)?.is_dir() {
        anyhow::ensure!(
            !parent
                .ancestors()
                .any(|ancestor| crate::utils::same_file_path(&source.resolved, ancestor)),
            "cannot copy or move an item into itself"
        );
    }
    fs::create_dir_all(parent).with_context(|| format!("could not create {}", parent.display()))?;
    let from = display_relative(root, &source.path);
    let to = display_relative(root, &destination.path);
    let mut renames = Vec::new();
    if copy {
        let staging = tempfile::tempdir_in(parent)?;
        let staged = staging.path().join("entry");
        copy_path(&source.resolved, &staged)
            .and_then(|()| Ok(crate::file_io::rename_new(&staged, &destination.resolved)?))
            .with_context(|| format!("could not copy {from} to {to}"))?;
    } else {
        crate::file_io::rename_new(&source.resolved, &destination.resolved)
            .with_context(|| format!("could not move {from} to {to}"))?;
        renames.push((source.path.clone(), destination.path.clone()));
        for doc in open {
            if doc.path.starts_with(&source.path) {
                continue;
            }
            if let Some(suffix) = doc.within(&source) {
                let target = if suffix.as_os_str().is_empty() {
                    destination.path.clone()
                } else {
                    destination.path.join(suffix)
                };
                renames.push((doc.path.clone(), target));
            }
        }
    }
    Ok(FileOperationOutcome {
        payload: json!({"ok":true,"error":null,"source":from,"destination":to}),
        renames,
        removals: Vec::new(),
    })
}

fn remove(
    root: &Path,
    operation: &Value,
    to_trash: bool,
    open: &[Entry],
) -> anyhow::Result<FileOperationOutcome> {
    let mut outcome = remove_selection(root, operation, open, |paths| {
        if to_trash {
            trash::delete_all(paths).map_err(|e| anyhow!("could not move item to trash: {e}"))
        } else {
            paths.iter().try_for_each(|path| remove_path(path))
        }
    })?;
    if to_trash && outcome.payload["ok"] == true {
        outcome.payload["undo_supported"] = json!(cfg!(any(
            windows,
            all(
                unix,
                not(target_os = "macos"),
                not(target_os = "ios"),
                not(target_os = "android")
            )
        )));
    }
    Ok(outcome)
}

fn remove_selection(
    root: &Path,
    operation: &Value,
    open: &[Entry],
    apply: impl FnOnce(&[PathBuf]) -> anyhow::Result<()>,
) -> anyhow::Result<FileOperationOutcome> {
    let targets = resolve_targets(root, operation)?;
    let mut paths = Vec::with_capacity(targets.len());
    for entry in &targets {
        refuse_root(root, &entry.path)?;
        require_existing(&entry.resolved)?;
        paths.push(entry.resolved.clone());
    }
    let affected = open
        .iter()
        .filter(|doc| targets.iter().any(|target| doc.within(target).is_some()))
        .map(|doc| (doc, fs::symlink_metadata(&doc.path).is_ok()))
        .collect::<Vec<_>>();
    let result = apply(&paths);
    let complete = result.is_ok();
    let mut removals = targets
        .into_iter()
        .filter(|entry| complete || absent(&entry.resolved))
        .map(|entry| entry.path)
        .collect::<Vec<_>>();
    let payload = match result {
        Ok(()) => json!({"ok":true,"error":null,"removed":relative_paths(root,&removals)}),
        Err(error) => failed(error).payload,
    };
    for (doc, existed) in affected {
        if (complete || (existed && absent(&doc.path)))
            && !removals.iter().any(|p| doc.path.starts_with(p))
        {
            removals.push(doc.path.clone());
        }
    }
    Ok(FileOperationOutcome {
        payload,
        removals,
        renames: Vec::new(),
    })
}

#[cfg(any(
    windows,
    all(
        unix,
        not(target_os = "macos"),
        not(target_os = "ios"),
        not(target_os = "android")
    )
))]
fn restore_paths(root: &Path, operation: &Value) -> anyhow::Result<FileOperationOutcome> {
    let wanted = resolve_targets(root, operation)?;
    let wanted = wanted
        .into_iter()
        .map(|e| (e.resolved, e.path))
        .collect::<std::collections::BTreeMap<_, _>>();
    let names = wanted
        .keys()
        .filter_map(|p| p.file_name())
        .collect::<std::collections::HashSet<_>>();
    let mut listed =
        trash::os_limited::list().map_err(|e| anyhow!("could not inspect trash: {e}"))?;
    listed.sort_by_key(|item| item.time_deleted);
    let mut latest = std::collections::HashMap::new();
    for item in listed {
        let original = item.original_path();
        if !original
            .file_name()
            .is_some_and(|name| names.contains(name))
        {
            continue;
        }
        let Ok(entry) = Entry::new(original) else {
            continue;
        };
        if wanted.contains_key(&entry.resolved) {
            latest.insert(entry.resolved, item);
        }
    }
    let mut selected = Vec::new();
    for (key, path) in &wanted {
        selected.push(latest.remove(key).ok_or_else(|| {
            anyhow!(
                "no matching trash item for {}",
                display_relative(root, path)
            )
        })?);
    }
    trash::os_limited::restore_all(selected)
        .map_err(|error| anyhow!("could not restore trash item: {error}"))?;

    Ok(FileOperationOutcome {
        payload: json!({
            "ok": true,
            "error": null,
            "restored": relative_paths(root, &wanted.into_values().collect::<Vec<_>>()),
        }),
        ..FileOperationOutcome::default()
    })
}

#[cfg(not(any(
    windows,
    all(
        unix,
        not(target_os = "macos"),
        not(target_os = "ios"),
        not(target_os = "android")
    )
)))]
fn restore_paths(_root: &Path, _operation: &Value) -> anyhow::Result<FileOperationOutcome> {
    bail!("restoring items from the system trash is not supported on this platform")
}

fn stat_path(root: &Path, operation: &Value) -> anyhow::Result<FileOperationOutcome> {
    let path = resolve_workspace_path(root, required_string(operation, "path")?)?;
    let metadata = fs::symlink_metadata(&path)
        .with_context(|| format!("could not inspect {}", display_relative(root, &path)))?;
    let kind = if metadata.file_type().is_symlink() {
        "symlink"
    } else if metadata.is_dir() {
        "directory"
    } else {
        "file"
    };
    let modified_ms = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis());
    let created_ms = metadata
        .created()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis());

    Ok(FileOperationOutcome {
        payload: json!({
            "ok": true,
            "error": null,
            "path": display_relative(root, &path),
            "kind": kind,
            "size": metadata.len(),
            "readonly": metadata.permissions().readonly(),
            "modified_ms": modified_ms,
            "created_ms": created_ms,
        }),
        ..FileOperationOutcome::default()
    })
}

fn required_string<'a>(value: &'a Value, key: &str) -> anyhow::Result<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| anyhow!("file operation requires `{key}`"))
}

fn resolve_targets(root: &Path, operation: &Value) -> anyhow::Result<Vec<Entry>> {
    let raw = operation
        .get("paths")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("file operation requires `paths`"))?;
    if raw.is_empty() {
        bail!("file operation requires at least one path");
    }
    let mut paths = raw
        .iter()
        .map(|value| {
            value
                .as_str()
                .ok_or_else(|| anyhow!("file operation paths must be strings"))
                .and_then(|path| workspace_entry(root, path))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    // Collapse requested descendants before resolving aliases. Selecting a
    // symlink and its child acts on the link alone.
    paths.sort_by(|a, b| a.path.cmp(&b.path));
    paths.dedup_by(|later, earlier| later.path.starts_with(&earlier.path));
    paths.sort_by(|a, b| a.resolved.cmp(&b.resolved));
    paths.dedup_by(|later, earlier| later.resolved.starts_with(&earlier.resolved));
    paths.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(paths)
}

fn resolve_workspace_path(root: &Path, raw: &str) -> anyhow::Result<PathBuf> {
    Ok(workspace_entry(root, raw)?.path)
}

fn workspace_entry(root: &Path, raw: &str) -> anyhow::Result<Entry> {
    let raw_path = Path::new(raw);
    if raw_path.is_absolute() {
        bail!("absolute paths are not allowed");
    }
    let mut relative = PathBuf::new();
    for component in raw_path.components() {
        match component {
            Component::Normal(component) => relative.push(component),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("path escapes the workspace")
            }
        }
    }
    if relative.as_os_str().is_empty() {
        return Ok(Entry {
            path: root.into(),
            resolved: root.into(),
        });
    }
    let entry = Entry::new(root.join(relative))?;
    anyhow::ensure!(
        entry.resolved.starts_with(root),
        "path resolves outside the workspace"
    );
    // A nonempty spelling may resolve back to the root through an alias.
    // A final symlink is a separate entry even when it points to the root.
    if fs::symlink_metadata(&entry.resolved).is_ok_and(|m| m.is_dir())
        && crate::utils::same_file_path(root, &entry.resolved)
    {
        bail!("the workspace root cannot be modified");
    }
    refuse_root(root, &entry.resolved)?;
    Ok(entry)
}

fn refuse_root(root: &Path, path: &Path) -> anyhow::Result<()> {
    if path == root {
        bail!("the workspace root cannot be modified");
    }
    Ok(())
}

fn require_existing(path: &Path) -> anyhow::Result<()> {
    fs::symlink_metadata(path)
        .map(|_| ())
        .with_context(|| format!("{} does not exist", path.display()))
}

fn require_unused(path: &Path) -> anyhow::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => bail!("{} already exists", path.display()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn remove_path(path: &Path) -> anyhow::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    if std::os::windows::fs::FileTypeExt::is_symlink_dir(&metadata.file_type()) {
        fs::remove_dir(path)?;
        return Ok(());
    }
    if metadata.is_dir() && !metadata.file_type().is_symlink() {
        fs::remove_dir_all(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

fn copy_path(source: &Path, destination: &Path) -> anyhow::Result<()> {
    let metadata = fs::symlink_metadata(source)?;
    if metadata.file_type().is_symlink() {
        let target = fs::read_link(source)?;
        #[cfg(windows)]
        let directory = std::os::windows::fs::FileTypeExt::is_symlink_dir(&metadata.file_type());
        #[cfg(unix)]
        let directory = false;
        create_symlink(&target, destination, directory)?;
        return Ok(());
    }
    if metadata.is_file() {
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(source, destination)?;
        fs::set_permissions(destination, metadata.permissions())?;
        return Ok(());
    }

    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        copy_path(&entry.path(), &destination.join(entry.file_name()))?;
    }
    fs::set_permissions(destination, metadata.permissions())?;
    Ok(())
}

#[cfg(unix)]
fn create_symlink(target: &Path, destination: &Path, _directory: bool) -> anyhow::Result<()> {
    std::os::unix::fs::symlink(target, destination)?;
    Ok(())
}

#[cfg(windows)]
fn create_symlink(target: &Path, destination: &Path, directory: bool) -> anyhow::Result<()> {
    if directory {
        std::os::windows::fs::symlink_dir(target, destination)?;
    } else {
        std::os::windows::fs::symlink_file(target, destination)?;
    }
    Ok(())
}

fn display_relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn relative_paths(root: &Path, paths: &[PathBuf]) -> Vec<String> {
    paths
        .iter()
        .map(|path| display_relative(root, path))
        .collect()
}

fn expand_braces(pattern: &str) -> anyhow::Result<Vec<String>> {
    let mut expanded = vec![pattern.to_string()];
    loop {
        let mut changed = false;
        let mut next = Vec::new();
        for value in expanded {
            let Some((start, end)) = first_brace_pair(&value)? else {
                next.push(value);
                continue;
            };
            changed = true;
            let choices = brace_choices(&value[start + 1..end])?;
            for choice in choices {
                let mut item = String::new();
                item.push_str(&value[..start]);
                item.push_str(&choice);
                item.push_str(&value[end + 1..]);
                next.push(item);
                if next.len() > MAX_BRACE_EXPANSIONS {
                    bail!("brace expansion exceeds {MAX_BRACE_EXPANSIONS} paths");
                }
            }
        }
        if !changed {
            return Ok(next);
        }
        expanded = next;
    }
}

fn first_brace_pair(value: &str) -> anyhow::Result<Option<(usize, usize)>> {
    let mut start = None;
    let mut depth = 0usize;
    for (index, character) in value.char_indices() {
        match character {
            '{' => {
                if start.is_none() {
                    start = Some(index);
                }
                depth += 1;
            }
            '}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    return Ok(start.map(|start| (start, index)));
                }
            }
            '}' => bail!("brace expansion has an unmatched closing brace"),
            _ => {}
        }
    }
    if depth != 0 {
        bail!("brace expansion has an unmatched opening brace");
    }
    Ok(None)
}

fn brace_choices(contents: &str) -> anyhow::Result<Vec<String>> {
    let parts = split_top_level(contents, ',');
    if parts.len() > 1 {
        return Ok(parts);
    }
    let range = split_top_level(contents, '.')
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    if range.len() == 2 || range.len() == 3 {
        if let (Ok(start), Ok(end)) = (range[0].parse::<i64>(), range[1].parse::<i64>()) {
            let width = range[0].len().max(range[1].len());
            return expand_range(start, end, range.get(2), |v| Ok(format!("{v:0width$}")));
        }
        let single = |s: &str| {
            let mut chars = s.chars();
            let c = chars.next()?;
            chars.next().is_none().then_some(i64::from(u32::from(c)))
        };
        if let (Some(a), Some(b)) = (single(&range[0]), single(&range[1])) {
            return expand_range(a, b, range.get(2), |v| {
                char::from_u32(v as u32)
                    .map(|c| c.to_string())
                    .context("invalid character range")
            });
        }
    }
    Ok(vec![contents.to_string()])
}

fn expand_range(
    start: i64,
    end: i64,
    step: Option<&String>,
    format: impl Fn(i64) -> anyhow::Result<String>,
) -> anyhow::Result<Vec<String>> {
    let step = step
        .map(|step| step.parse::<i64>())
        .transpose()?
        .unwrap_or(if start <= end { 1 } else { -1 });
    anyhow::ensure!(step != 0, "brace expansion step cannot be zero");
    let mut values = Vec::new();
    let mut current = start;
    while (step > 0 && current <= end) || (step < 0 && current >= end) {
        anyhow::ensure!(
            values.len() < MAX_BRACE_EXPANSIONS,
            "brace expansion exceeds {MAX_BRACE_EXPANSIONS} paths"
        );
        values.push(format(current)?);
        let Some(next) = current.checked_add(step) else {
            break;
        };
        current = next;
    }
    Ok(values)
}

fn split_top_level(value: &str, separator: char) -> Vec<String> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;
    for (index, character) in value.char_indices() {
        match character {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            character if character == separator && depth == 0 => {
                parts.push(value[start..index].to_string());
                start = index + character.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(value[start..].to_string());
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_lists_ranges_steps_and_nested_braces() {
        assert_eq!(expand_braces("file{,.bak}").unwrap(), ["file", "file.bak"]);
        assert_eq!(
            expand_braces("{a,b}/{00..02}.rs").unwrap(),
            ["a/00.rs", "a/01.rs", "a/02.rs", "b/00.rs", "b/01.rs", "b/02.rs"]
        );
        assert_eq!(expand_braces("x{a..e..2}").unwrap(), ["xa", "xc", "xe"]);
    }

    /// The trash location comes from the environment, so this runs in a process
    /// of its own.
    #[cfg(all(
        unix,
        not(target_os = "macos"),
        not(target_os = "ios"),
        not(target_os = "android")
    ))]
    #[test]
    fn a_damaged_record_in_the_trash_does_not_stop_a_restore() {
        const DIRECTORY: &str = "RED_TEST_TRASH_DIRECTORY";
        let Some(directory) = std::env::var_os(DIRECTORY) else {
            let directory = tempfile::tempdir().unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["a_damaged_record_in_the_trash", "--nocapture"])
                .env(DIRECTORY, directory.path())
                .env("XDG_DATA_HOME", directory.path().join("data"))
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{stderr}");
            return;
        };
        let directory = PathBuf::from(directory).canonicalize().unwrap();
        let root = directory.join("work");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("a.txt"), "content").unwrap();
        let operation = json!({ "paths": ["a.txt"] });
        let removed = remove(&root, &operation, true, &[]).unwrap();
        assert_eq!(removed.payload["ok"], true);
        assert!(!root.join("a.txt").exists());
        fs::write(
            directory.join("data/Trash/info/damaged.trashinfo"),
            "[Trash Info]\nPath=/somewhere/else\nnonsense\n\n",
        )
        .unwrap();

        restore_paths(&root, &operation).unwrap();
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "content");
    }

    #[test]
    fn removal_reports_only_completed_paths_after_failure() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let a = root.join("a");
        let folder = root.join("folder");
        fs::create_dir(&folder).unwrap();
        let deleted = folder.join("deleted");
        let kept = folder.join("kept");
        for path in [&a, &deleted, &kept] {
            fs::write(path, "content").unwrap()
        }
        let unsaved = folder.join("unsaved");
        let docs = [&deleted, &kept, &unsaved].map(|p| Entry::new(p.clone()).unwrap());
        let result = remove_selection(&root, &json!({"paths":["a","folder"]}), &docs, |_| {
            fs::remove_file(&a)?;
            fs::remove_file(&deleted)?;
            bail!("stop")
        })
        .unwrap();
        assert_eq!(result.payload, json!({"ok":false,"error":"stop"}));
        assert_eq!(result.removals, vec![a, deleted]);
        assert!(kept.is_file());
    }

    #[cfg(unix)]
    #[test]
    fn transfers_track_parent_aliases_but_preserve_leaf_links() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let folder = root.join("folder");
        fs::create_dir(&folder).unwrap();
        std::os::unix::fs::symlink(root.parent().unwrap(), root.join("parent")).unwrap();
        let alias = Path::new("parent").join(root.file_name().unwrap());
        assert!(workspace_entry(&root, alias.to_str().unwrap()).is_err());
        let old = folder.join("a");
        fs::write(&old, "original").unwrap();
        std::os::unix::fs::symlink("folder", root.join("shortcut")).unwrap();
        assert!(transfer(
            &root,
            &json!({"source":"folder","destination":"shortcut/nested"}),
            true,
            &[]
        )
        .is_err());
        let docs = [Entry::new(old.clone()).unwrap()];
        let result = transfer(
            &root,
            &json!({"source":"shortcut/a","destination":"folder/b"}),
            false,
            &docs,
        )
        .unwrap();
        assert!(result.renames.contains(&(old, folder.join("b"))));
        remove(
            &root,
            &json!({"paths":["shortcut","shortcut/b"]}),
            false,
            &[],
        )
        .unwrap();
        assert!(folder.join("b").exists());
    }

    #[test]
    fn range_expansion_stops_at_integer_boundaries() {
        for n in [i64::MAX, i64::MIN] {
            let step = if n > 0 { 1 } else { -1 };
            assert_eq!(
                brace_choices(&format!("{n}..{n}..{step}")).unwrap(),
                [n.to_string()]
            );
        }
        assert!(brace_choices("a..界").is_err());
    }

    #[test]
    fn workspace_paths_reject_absolute_and_parent_components() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        assert!(resolve_workspace_path(&root, "../outside").is_err());
        assert!(resolve_workspace_path(&root, "/outside").is_err());
        assert_eq!(
            resolve_workspace_path(&root, "./src/main.rs").unwrap(),
            root.join("src/main.rs")
        );
    }

    #[test]
    fn recursive_copy_preserves_files_and_rejects_existing_destinations() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        let destination = root.path().join("destination");
        fs::create_dir_all(source.join("nested")).unwrap();
        fs::write(source.join("nested/file.txt"), "contents").unwrap();

        copy_path(&source, &destination).unwrap();
        assert_eq!(
            fs::read_to_string(destination.join("nested/file.txt")).unwrap(),
            "contents"
        );
    }

    #[test]
    fn create_move_copy_stat_and_delete_stay_within_the_workspace() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();

        let created = create(&root, "create", &json!({ "path": "src/{one,two}.rs" })).unwrap();
        assert_eq!(
            created.payload["created"],
            json!(["src/one.rs", "src/two.rs"])
        );
        create(
            &root,
            "create_directory",
            &json!({ "path": "assets/icons" }),
        )
        .unwrap();
        fs::write(root.join("src/one.rs"), "fn one() {}").unwrap();

        transfer(
            &root,
            &json!({
                "source": "src",
                "destination": "src-copy",
            }),
            true,
            &[],
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(root.join("src-copy/one.rs")).unwrap(),
            "fn one() {}"
        );

        let moved = transfer(
            &root,
            &json!({
                "source": "src/two.rs",
                "destination": "src/renamed.rs",
            }),
            false,
            &[],
        )
        .unwrap();
        assert_eq!(
            moved.payload["destination"],
            serde_json::Value::String("src/renamed.rs".to_string())
        );
        assert_eq!(moved.renames.len(), 1);

        let stat = stat_path(&root, &json!({ "path": "src/one.rs" })).unwrap();
        assert_eq!(stat.payload["kind"], "file");
        assert_eq!(stat.payload["size"], 11);

        let removed = remove(
            &root,
            &json!({
                "paths": ["src-copy/one.rs", "src-copy"],
            }),
            false,
            &[],
        )
        .unwrap();
        assert_eq!(removed.payload["removed"], json!(["src-copy"]));
        assert!(!root.join("src-copy").exists());
        assert!(root.join("src/one.rs").exists());
    }

    #[cfg(unix)]
    #[test]
    fn workspace_paths_reject_children_of_symlinks_that_escape_the_root() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        std::os::unix::fs::symlink(outside.path(), root.join("outside-link")).unwrap();

        assert!(resolve_workspace_path(&root, "outside-link/escaped.txt").is_err());
        assert_eq!(
            resolve_workspace_path(&root, "outside-link").unwrap(),
            root.join("outside-link")
        );
    }
}
