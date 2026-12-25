//! Tool descriptions safe to show in the Agent pane.
use crate::agent_backend::types::{ToolActivity, ToolKind, ToolStatus};
use serde_json::Value;
use std::path::Path;

pub(crate) fn started(id: &str, tool: &str, arguments: &Value, cwd: &Path) -> ToolActivity {
    let full_path = label(arguments["path"].as_str().unwrap_or("file"), 2048);
    let path = compact_path(&full_path, cwd);
    let (kind, title) = tool_title(tool, arguments, &path);
    let (_, full_title) = tool_title(tool, arguments, &full_path);
    ToolActivity {
        tool_call_id: id.to_string(),
        kind,
        title: label(&title, 72),
        full_title,
        status: ToolStatus::InProgress,
        detail: String::new(),
        picture: String::new(),
    }
}

fn tool_title(tool: &str, arguments: &Value, path: &str) -> (ToolKind, String) {
    match tool {
        "list_files" => (ToolKind::List, "Listing workspace files".to_string()),
        "search_files" => (
            ToolKind::Search,
            format!(
                "Searching for {}",
                label(arguments["query"].as_str().unwrap_or("text"), 80)
            ),
        ),
        "read_file" => (ToolKind::Read, format!("Reading {path}")),
        "write_file" | "apply_edits" => (ToolKind::Edit, format!("Editing {path}")),
        "create_directory" => (
            ToolKind::Create,
            format!("Creating {}/", path.trim_end_matches('/')),
        ),
        "get_editor_state" => (ToolKind::Inspect, "Inspecting editor state".to_string()),
        "open_file" => (ToolKind::Inspect, format!("Opening {path}")),
        "select_text" => (ToolKind::Inspect, format!("Selecting text in {path}")),
        "run_editor_action" => (
            ToolKind::Inspect,
            format!(
                "Running editor action {}",
                label(arguments["action"].as_str().unwrap_or(""), 80)
            ),
        ),
        "run_in_terminal" => (
            ToolKind::Tool,
            format!(
                "$ {}",
                label(arguments["command"].as_str().unwrap_or("command"), 1024)
            ),
        ),
        "read_terminal" => (ToolKind::Tool, "Reading a terminal".to_string()),
        "stop_terminal" => (ToolKind::Tool, "Stopping a command".to_string()),
        "lsp_status" => (
            ToolKind::Inspect,
            format!("Checking language-server status for {path}"),
        ),
        "lsp_diagnostics" => match arguments["scope"].as_str().unwrap_or("workspace") {
            "file" => (
                ToolKind::Diagnostics,
                format!("Checking diagnostics for {path}"),
            ),
            "open_buffers" => (
                ToolKind::Diagnostics,
                "Checking diagnostics for open buffers".to_string(),
            ),
            _ => (
                ToolKind::Diagnostics,
                "Checking workspace diagnostics".to_string(),
            ),
        },
        "lsp_prepare_rename" => (
            ToolKind::Rename,
            format!("Checking rename support for {path}"),
        ),
        "lsp_preview_rename" => (ToolKind::Rename, format!("Previewing rename in {path}")),
        "lsp_apply_edit" => (ToolKind::Edit, "Applying language-server edits".to_string()),
        _ => (ToolKind::Tool, format!("Running {}", label(tool, 80))),
    }
}

pub(crate) fn compact_path(path: &str, cwd: &Path) -> String {
    let path = Path::new(path);
    let display = path.strip_prefix(cwd).unwrap_or_else(|_| {
        // Rooted paths need shortening even without a Windows drive prefix.
        if path.has_root() {
            path.file_name().map(Path::new).unwrap_or(path)
        } else {
            path
        }
    });
    let text = display.to_string_lossy();
    if text.chars().count() <= 52 {
        text.into_owned()
    } else {
        let tail: String = text.chars().rev().take(49).collect();
        format!("…{}", tail.chars().rev().collect::<String>())
    }
}

pub(crate) fn label(text: &str, limit: usize) -> String {
    let mut chars = text
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch });
    let mut result: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        result.push('…');
    }
    result
}

/// Both providers can report successful delivery of a refused edit. Classify
/// the editor's outcome separately, without displaying the raw result.
pub(crate) fn edit_outcome(activity: &mut ToolActivity, result: &Value) {
    if !matches!(activity.kind, ToolKind::Edit | ToolKind::Create) {
        return;
    }
    if result["ok"] == false {
        activity.status = if result["declined"] == true {
            ToolStatus::Cancelled
        } else {
            ToolStatus::Failed
        };
        if let Some(error) = result["error"].as_str() {
            activity.detail = label(error, 2048);
        }
    }
    let verb = if result["declined"] == true {
        "Declined"
    } else if result["applied"] == false {
        "Blocked"
    } else if result["already_exists"] == true {
        "Already exists"
    } else if result["changed"] == false {
        "Unchanged"
    } else if result["created"] == true || result["already_exists"] == false {
        "Created"
    } else if result["changed"] == true {
        "Modified"
    } else if let Some(files) = result["files"]
        .as_array()
        .filter(|_| result["applied"] == true)
    {
        let title = if files.is_empty() {
            "No language-server changes"
        } else {
            "Applied language-server edits · Unsaved"
        };
        activity.title = title.into();
        activity.full_title = title.into();
        return;
    } else {
        return;
    };
    let save = if result["applied"] == true && result["saved"] == true {
        " · Saved"
    } else if result["applied"] == true && result["saved"] == false {
        " · Unsaved"
    } else {
        ""
    };
    for title in [&mut activity.title, &mut activity.full_title] {
        if let Some(path) = title
            .strip_prefix("Editing ")
            .or_else(|| title.strip_prefix("Creating "))
        {
            *title = format!("{verb} {path}{save}");
        }
    }
}

/// How the command behind a terminal tool is doing. Its output stays in the terminal.
pub(crate) fn terminal_outcome(activity: &mut ToolActivity, result: &Value) {
    if result["declined"] == true {
        activity.status = ToolStatus::Cancelled;
        activity.detail = "Declined".to_string();
        return;
    }
    let Some(status) = result["status"].as_str() else {
        return;
    };
    let outcome = match (status, result["exit_code"].as_i64()) {
        ("exited", Some(code)) => {
            if code != 0 && activity.full_title.starts_with("$ ") {
                activity.status = ToolStatus::Failed;
            }
            format!("Exit {code}")
        }
        ("running", _) => "Still running".to_string(),
        _ => "Stopped".to_string(),
    };
    activity.full_title = format!("{outcome} · {}", activity.full_title);
    activity.title = label(&activity.full_title, 72);
    activity.detail = outcome;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn delivery_success_does_not_imply_a_saved_edit() {
        for (result, status, title) in [
            (
                json!({"ok":false,"applied":false}),
                ToolStatus::Failed,
                "Blocked main",
            ),
            (
                json!({"ok":false,"applied":false,"declined":true}),
                ToolStatus::Cancelled,
                "Declined main",
            ),
            (
                json!({"ok":false,"applied":true,"changed":true,"saved":false}),
                ToolStatus::Failed,
                "Modified main · Unsaved",
            ),
            (
                json!({"ok":true,"applied":true,"changed":false,"saved":true}),
                ToolStatus::Completed,
                "Unchanged main · Saved",
            ),
            (
                json!({"ok":true,"applied":true,"changed":true,"created":true,"saved":true}),
                ToolStatus::Completed,
                "Created main · Saved",
            ),
        ] {
            let mut activity = started("1", "write_file", &json!({"path":"main"}), Path::new("."));
            activity.status = ToolStatus::Completed;
            edit_outcome(&mut activity, &result);
            assert_eq!(activity.title, title);
            assert_eq!(activity.status, status);
        }
    }
}
