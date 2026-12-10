//! Editor-aware tools and bounded workspace queries shared by the providers.
use super::{editor_tool_schemas, EditorToolCall, EditorToolRequest, ToolHost};
use crate::agent_backend::ids::TurnId;
#[cfg(unix)]
use crate::workspace_access::read_workspace_file;
use crate::workspace_access::validate_workspace_root;
use anyhow::{Context, Result};
use ignore::WalkBuilder;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

pub(crate) const TOOL_CONTENT_BYTES: usize = 960 * 1024;
pub(crate) const MAX_FILES: usize = 4096;
#[cfg(unix)]
const MAX_MATCHES: usize = 200;
#[cfg(unix)]
const MAX_SEARCH_BYTES: u64 = 32 * 1024 * 1024;
const MAX_WALK_ENTRIES: usize = 65_536;
const MAX_WALK_TIME: Duration = Duration::from_secs(5);
pub(crate) const NATIVE_GUIDANCE: &str = "You are working with the user in Red. Always use Red's list_files, search_files, read_file, apply_edits and write_file for workspace discovery, source reads and edits when supported. This lets the user follow your work and undo edits. Reserve native execution for running checks and commands that Red tools cannot perform. Red buffers include unsaved work. Read before writing and pass the exact numeric expected_revision from the result (0 for a missing file). In Code Mode, inspect the returned value and parse JSON text before accessing revision. Never retry a declined edit. A saved:false edit exists only in Red. Native commands and file tools see disk, can miss unsaved work, and do not participate in editor undo. Never overwrite user changes. Use native commands to run relevant checks. Report what ran and distinguish disk results from unsaved buffers. Use Red's LSP and annotation tools for diagnostics and review. Use open_file, select_text and navigation only when the user asks to navigate.";

pub(crate) const INSTRUCTIONS: &str = "You are Red's coding assistant. You have no shell or native patch tool. The read-only sandbox applies only to those missing tools: apply_edits and write_file are your supported way to change files, so when the user asks for a change, make it with them instead of describing it. Use list_files and search_files to locate relevant code. Use get_editor_state to see what the user is looking at. open_file, select_text, and run_editor_action move the user's view: use them only when the user asks to see, open, select, or navigate to something, never just to read code, which read_file does without disturbing them. Use create_directory to create workspace folders when needed; file writes also create missing parent directories. Use read_file when you need authoritative source beyond the supplied editor context. Read_file line numbers are one-based: any valid page may start a fresh read without expected_revision. When continuing a truncated read as one snapshot, pass the first page's revision as expected_revision and restart if the revision changes. Before editing or annotating a file, read it and pass that revision to apply_edits, write_file, or add_annotations. Use add_annotations for source-linked review comments that should not change code. Also use a small ordered set of annotations for source-grounded walkthroughs, explanations, or reviews when several code locations materially help the user follow the reasoning; do not annotate broad architecture or a single trivial location. Keep the connective explanation in your response, keep cards locally focused, and reference each relevant card with a descriptive Markdown link using the exact href returned by add_annotations. Use dismiss_annotations with stable IDs from add_annotations or get_editor_state; dismissal hides cards without deleting source or conversation history. The annotation navigation actions walk the active file and report the selected annotation through get_editor_state. Use lsp_status and lsp_diagnostics for structured language-server results. Read the source before lsp_prepare_rename or lsp_preview_rename, passing its revision and a zero-based UTF-16 position. Prefer semantic rename to text replacement. Inspect the preview, then use lsp_apply_edit with its plan_id when the user has requested that change. LSP edits update buffers but are NOT saved: report this clearly and never silently save unrelated user changes. Recheck diagnostics after edits, distinguishing provisional or unversioned reports from verified results and known-workspace coverage from a project check. You cannot run builds, tests, or other commands. When a change needs testing, say “Tests not run” and provide a copyable command. Mention that Native Codex mode enables command execution. Other successful file edits are saved to disk, except in a buffer that also holds the user's unsaved changes: Red asks the user, and the result has saved false when the edit was left unsaved at their request, or declined true when they chose not to apply it. Tell the user when an edit is unsaved, and never retry a declined edit. Annotations never change or save source. Keep responses concise.";
pub(crate) fn tool_definitions() -> Value {
    let mut tools = vec![
        json!({"type": "function", "name": "list_files", "description": "List one sorted page of workspace files, respecting ignore and sensitive-path policy. Continue at next_offset while it is present.", "inputSchema": {"type": "object", "properties": {"offset": {"type": "integer", "minimum": 0}, "limit": {"type": "integer", "minimum": 1, "maximum": MAX_FILES}}, "additionalProperties": false}}),
        json!({"type": "function", "name": "search_files", "description": "Search workspace text files.", "inputSchema": {"type": "object", "properties": {"query": {"type": "string"}}, "required": ["query"], "additionalProperties": false}}),
        json!({"type": "function", "name": "read_file", "description": "Read a bounded one-based line page through Red so unsaved contents and the current editor revision are visible. Any valid page may start a fresh read without expected_revision. To continue a truncated read as one snapshot, pass the first page's revision as expected_revision and restart if it changes.", "inputSchema": {"type": "object", "properties": {"path": {"type": "string"}, "start_line": {"type": "integer", "minimum": 1}, "line_count": {"type": "integer", "minimum": 1, "maximum": crate::agent_tools::MAX_AGENT_READ_LINES}, "expected_revision": {"type": "integer", "minimum": 0}}, "required": ["path"], "additionalProperties": false}}),
        json!({"type": "function", "name": "write_file", "description": "Replace complete file contents through Red and save them, creating missing parent directories. Use the revision returned by the first read_file page.", "inputSchema": {"type": "object", "properties": {"path": {"type": "string"}, "expected_revision": {"type": "integer", "minimum": 0}, "content": {"type": "string"}}, "required": ["path", "expected_revision", "content"], "additionalProperties": false}}),
    ];
    tools.extend(editor_tool_schemas("inputSchema"));
    Value::Array(tools)
}

pub(crate) async fn dispatch_turn_tool<H: ToolHost>(
    host: &Mutex<H>,
    cancelled: &Arc<AtomicBool>,
    session_id: &str,
    turn: Option<TurnId>,
    call: EditorToolCall,
) -> Result<Value> {
    let mut host = host.lock().await;
    anyhow::ensure!(!cancelled.load(Ordering::Relaxed), "inactive agent turn");
    host.editor_tool_for_turn(
        EditorToolRequest {
            session_id: crate::agent_backend::ids::SessionId::from_raw(session_id.to_string()),
            turn,
            call,
        },
        Arc::clone(cancelled),
    )
    .await
}

pub(crate) struct ToolContext<'a> {
    pub session_id: &'a str,
    pub turn: Option<TurnId>,
    pub cancelled: Arc<AtomicBool>,
    pub cwd: PathBuf,
    pub allow_sensitive_paths: bool,
}

impl ToolContext<'_> {
    pub async fn call<H: ToolHost>(
        self,
        host: &Mutex<H>,
        tool: &str,
        arguments: Value,
    ) -> Result<Value> {
        let Self {
            session_id,
            turn,
            cancelled,
            cwd,
            allow_sensitive_paths,
        } = self;
        let dispatch = |call| dispatch_turn_tool(host, &cancelled, session_id, turn, call);
        match tool {
            "list_files" => {
                let offset = arguments.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
                let limit = arguments
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(MAX_FILES as u64) as usize;
                anyhow::ensure!(
                    (1..=MAX_FILES).contains(&limit),
                    "invalid file-list page size"
                );
                let cancelled = Arc::clone(&cancelled);
                tokio::task::spawn_blocking(move || {
                    list_files(&cwd, offset, limit, &cancelled, allow_sensitive_paths)
                })
                .await
                .context("list_files task failed")?
            }
            "search_files" => {
                let query = required_string(&arguments, "query")?.to_string();
                let cancelled = Arc::clone(&cancelled);
                tokio::task::spawn_blocking(move || {
                    search_files(&cwd, &query, &cancelled, allow_sensitive_paths)
                })
                .await
                .context("search_files task failed")?
            }
            "read_file" => {
                let path = required_string(&arguments, "path")?;
                let start_line = match arguments.get("start_line") {
                    None => 1,
                    Some(value) => {
                        let Some(value) = value.as_u64() else {
                            anyhow::bail!(
                                "read_file: start_line must be an integer >= 1; received {value}"
                            );
                        };
                        anyhow::ensure!(
                            value >= 1,
                            "read_file: start_line must be >= 1; received {value}"
                        );
                        usize::try_from(value).map_err(|_| {
                                anyhow::anyhow!(
                                    "read_file: start_line is too large for this platform; received {value}"
                                )
                            })?
                    }
                };
                let line_count = match arguments.get("line_count") {
                    None => 400,
                    Some(value) => {
                        let Some(value) = value.as_u64() else {
                            anyhow::bail!(
                                    "read_file: line_count must be an integer between 1 and {}; received {value}",
                                    crate::agent_tools::MAX_AGENT_READ_LINES
                                );
                        };
                        anyhow::ensure!(
                            (1..=crate::agent_tools::MAX_AGENT_READ_LINES as u64).contains(&value),
                            "read_file: line_count must be between 1 and {}; received {value}",
                            crate::agent_tools::MAX_AGENT_READ_LINES
                        );
                        value as usize
                    }
                };
                let expected_revision = arguments.get("expected_revision").and_then(Value::as_u64);
                let page = dispatch(EditorToolCall::ReadFile {
                    path: path.to_string(),
                    start_line,
                    line_count,
                })
                .await?;
                if let Some(expected_revision) = expected_revision {
                    anyhow::ensure!(
                        page["revision"].as_u64() == Some(expected_revision),
                        "editor revision changed during paged read; restart from line 1"
                    );
                }
                Ok(page)
            }
            "write_file" => {
                let path = required_string(&arguments, "path")?;
                let expected_revision = arguments
                    .get("expected_revision")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| anyhow::anyhow!("write_file requires expected_revision"))?;
                let content = required_string(&arguments, "content")?.to_string();
                dispatch(EditorToolCall::WriteFile {
                    path: path.to_string(),
                    expected_revision,
                    content,
                })
                .await
            }
            "get_editor_state"
            | "open_file"
            | "select_text"
            | "apply_edits"
            | "create_directory"
            | "add_annotations"
            | "dismiss_annotations"
            | "plugin_command"
            | "plugin_check"
            | "plugin_help"
            | "run_editor_action"
            | "lsp_status"
            | "lsp_diagnostics"
            | "lsp_prepare_rename"
            | "lsp_preview_rename"
            | "lsp_apply_edit" => dispatch(EditorToolCall::parse(tool, arguments)?).await,
            _ => anyhow::bail!("unsupported editor tool"),
        }
    }
}
struct FilePaths {
    files: Vec<String>,
    truncated: bool,
}

pub(crate) fn list_files(
    root: &Path,
    offset: usize,
    limit: usize,
    cancelled: &AtomicBool,
    allow_sensitive_paths: bool,
) -> Result<Value> {
    let listed = list_file_paths(root, cancelled, allow_sensitive_paths)?;
    let start = offset.min(listed.files.len());
    let end = start.saturating_add(limit).min(listed.files.len());
    let files = listed.files[start..end].to_vec();
    let has_more = end < listed.files.len();
    Ok(json!({
        "files": files,
        "truncated": listed.truncated || has_more,
        "next_offset": has_more.then_some(end),
    }))
}

fn list_file_paths(
    root: &Path,
    cancelled: &AtomicBool,
    allow_sensitive_paths: bool,
) -> Result<FilePaths> {
    validate_workspace_root(root)?;
    let mut files = Vec::new();
    let mut entries = 0_usize;
    let started = Instant::now();
    let mut truncated = false;
    for entry in WalkBuilder::new(root)
        .follow_links(false)
        .hidden(false)
        .filter_entry(|entry| {
            !crate::workspace_access::is_vcs_metadata_path(Path::new(entry.file_name()))
        })
        .build()
    {
        if cancelled.load(Ordering::Relaxed) {
            anyhow::bail!("agent turn was cancelled");
        }
        entries = entries.saturating_add(1);
        if entries > MAX_WALK_ENTRIES || started.elapsed() >= MAX_WALK_TIME {
            truncated = true;
            break;
        }
        let entry = entry?;
        if entry.file_type().is_some_and(|kind| kind.is_file())
            && (allow_sensitive_paths
                || !crate::workspace_access::agent_context_path_is_sensitive(entry.path()))
        {
            if let Ok(path) = entry.path().strip_prefix(root) {
                files.push(path.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    files.sort_unstable();
    Ok(FilePaths { files, truncated })
}

pub(crate) fn search_files(
    root: &Path,
    query: &str,
    cancelled: &AtomicBool,
    allow_sensitive_paths: bool,
) -> Result<Value> {
    anyhow::ensure!(
        !query.is_empty() && query.len() <= 1024,
        "invalid search query"
    );
    #[cfg(not(unix))]
    {
        let _ = (root, cancelled, allow_sensitive_paths);
        anyhow::bail!("workspace content search is unavailable on this platform");
    }

    #[cfg(unix)]
    {
        let files = list_file_paths(root, cancelled, allow_sensitive_paths)?;
        let mut matches = Vec::new();
        let mut searched = 0_u64;
        let mut truncated = files.truncated;
        for relative in files.files {
            if cancelled.load(Ordering::Relaxed) {
                anyhow::bail!("agent turn was cancelled");
            }
            let Some(content) = read_workspace_file(root, &relative, TOOL_CONTENT_BYTES)? else {
                continue;
            };
            searched = searched.saturating_add(content.len() as u64);
            if searched > MAX_SEARCH_BYTES {
                truncated = true;
                break;
            }
            for (line, text) in content.lines().enumerate() {
                if cancelled.load(Ordering::Relaxed) {
                    anyhow::bail!("agent turn was cancelled");
                }
                if text.contains(query) {
                    matches.push(json!({
                        "path": relative,
                        "line": line + 1,
                        "text": text.chars().take(300).collect::<String>()
                    }));
                    if matches.len() == MAX_MATCHES {
                        return Ok(json!({"matches": matches, "truncated": true}));
                    }
                }
            }
        }
        Ok(json!({"matches": matches, "truncated": truncated}))
    }
}

fn required_string<'a>(arguments: &'a Value, name: &str) -> Result<&'a str> {
    arguments
        .get(name)
        .and_then(Value::as_str)
        .with_context(|| format!("missing string argument {name}"))
}

const TOOL_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) fn tool_timeout(tool: &str) -> Duration {
    // A file write can wait for the user to decide about unsaved changes.
    if matches!(tool, "apply_edits" | "write_file") {
        crate::agent_tools::USER_DECISION_TOOL_TIMEOUT
    } else {
        TOOL_TIMEOUT
    }
}
