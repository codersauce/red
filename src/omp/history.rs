//! Read a bounded view of oh-my-pi session files for this workspace.

use std::{
    fs,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use anyhow::{ensure, Context, Result};
use serde_json::Value;
use uuid::Uuid;

use super::content::split_images;
use crate::{
    agent_backend::types::{
        RestoredHistory, RestoredItem, RestoredTurn, SessionPage, SessionPreview, SessionQuery,
        SessionSummary,
    },
    agent_conversation::typed_prompt,
    agent_tools::presentation::label,
};

const LIST_LIMIT: usize = 100;
const SCAN_LIMIT: usize = 4 * 1024 * 1024;

pub(super) fn valid_id(id: &str) -> bool {
    Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id)
}

fn session_id(name: &str) -> Option<&str> {
    let stem = name.strip_suffix(".jsonl")?;
    let id = stem.rsplit_once('_').map(|(_, id)| id).unwrap_or(stem);
    valid_id(id).then_some(id)
}

fn header(path: &Path) -> Result<(String, String, String)> {
    let file = fs::File::open(path)?;
    let mut id = String::new();
    let mut cwd = String::new();
    let mut title = String::new();
    for line in BufReader::new(file.take(64 * 1024)).split(b'\n') {
        let Ok(value) = serde_json::from_slice::<Value>(&line?) else {
            continue;
        };
        if value["type"] == "title" {
            title = value["title"].as_str().unwrap_or_default().into();
        }
        if value["type"] == "session" {
            id = value["id"].as_str().unwrap_or_default().into();
            cwd = value["cwd"].as_str().unwrap_or_default().into();
            if title.is_empty() {
                title = value["title"].as_str().unwrap_or_default().into();
            }
            break;
        }
    }
    ensure!(valid_id(&id) && !cwd.is_empty(), "Not an oh-my-pi session");
    Ok((id, cwd, title))
}

fn same_workspace(recorded: &str, cwd: &Path) -> bool {
    Path::new(recorded) == cwd || fs::canonicalize(recorded).ok().as_deref() == Some(cwd)
}

pub(super) fn sessions(root: &Path, query: SessionQuery) -> Result<SessionPage> {
    let mut found = Vec::new();
    if root.is_dir() {
        collect(root, query.exclude_session_id.as_deref(), &mut found)?;
        for dir in fs::read_dir(root)? {
            let dir = dir?;
            if dir.file_type()?.is_dir() {
                collect(&dir.path(), query.exclude_session_id.as_deref(), &mut found)?;
            }
        }
    }
    found.sort_unstable_by_key(|entry| std::cmp::Reverse(entry.0));
    let needle = query.query.trim().to_lowercase();
    let mut page = SessionPage {
        sessions: Vec::new(),
        more: false,
    };
    for (modified, path, id) in found {
        let Ok((recorded_id, cwd, title)) = header(&path) else {
            continue;
        };
        if recorded_id != id {
            continue;
        }
        // Preview and restore refuse another workspace, so listing one would only fail later.
        if !same_workspace(&cwd, &query.cwd) {
            continue;
        }
        let mut snippet = String::new();
        if !needle.is_empty() && !title.to_lowercase().contains(&needle) {
            if !query.search_contents {
                continue;
            }
            let Ok(history) = read_file(&path) else {
                continue;
            };
            let matched = history
                .turns
                .iter()
                .flat_map(|turn| &turn.items)
                .find_map(|item| match item {
                    RestoredItem::User {
                        text: Some(text), ..
                    }
                    | RestoredItem::Agent { text, .. }
                        if text.to_lowercase().contains(&needle) =>
                    {
                        Some(label(text, 160))
                    }
                    _ => None,
                });
            let Some(matched) = matched else { continue };
            snippet = matched;
        }
        if page.sessions.len() == LIST_LIMIT {
            page.more = true;
            break;
        }
        let date = chrono::DateTime::from_timestamp(modified as i64, 0)
            .map(|value| {
                value
                    .with_timezone(&chrono::Local)
                    .format("%Y-%m-%d")
                    .to_string()
            })
            .unwrap_or_default();
        page.sessions.push(SessionSummary {
            id,
            cwd,
            label: if title.is_empty() {
                "oh-my-pi".into()
            } else {
                label(&title, 100)
            },
            detail: "oh-my-pi".into(),
            snippet,
            source: "oh-my-pi".into(),
            time_group: date,
            is_red: true,
            resumable: true,
            updated_at: modified as i64,
        });
    }
    Ok(page)
}

pub(super) fn read(root: &Path, cwd: &Path, id: &str) -> Result<RestoredHistory> {
    read_file(&locate(root, cwd, id)?)
}

/// Session file for this workspace. CLI sessions live in a folder under the root.
pub(super) fn locate(root: &Path, cwd: &Path, id: &str) -> Result<PathBuf> {
    ensure!(valid_id(id), "Invalid oh-my-pi session ID");
    let path = find(root, id)?.context("oh-my-pi conversation not found")?;
    let (_, recorded, _) = header(&path)?;
    ensure!(
        same_workspace(&recorded, cwd),
        "oh-my-pi conversation belongs to another workspace"
    );
    Ok(path)
}

fn collect(
    dir: &Path,
    exclude: Option<&str>,
    found: &mut Vec<(u64, PathBuf, String)>,
) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(id) = session_id(name) else { continue };
        if exclude == Some(id) {
            continue;
        }
        let modified = entry
            .metadata()?
            .modified()?
            .duration_since(UNIX_EPOCH)?
            .as_secs();
        found.push((modified, entry.path(), id.to_string()));
    }
    Ok(())
}

fn find(root: &Path, id: &str) -> Result<Option<PathBuf>> {
    if !root.is_dir() {
        return Ok(None);
    }
    let mut found = Vec::new();
    collect(root, None, &mut found)?;
    for dir in fs::read_dir(root)? {
        let dir = dir?;
        if dir.file_type()?.is_dir() {
            collect(&dir.path(), None, &mut found)?;
        }
    }
    Ok(found
        .into_iter()
        .find(|(_, _, found_id)| found_id == id)
        .map(|(_, path, _)| path))
}

fn read_file(path: &Path) -> Result<RestoredHistory> {
    let mut file = fs::File::open(path)?;
    let len = file.metadata()?.len();
    let start = len.saturating_sub(SCAN_LIMIT as u64);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(SCAN_LIMIT as u64).read_to_end(&mut bytes)?;
    let mut history = RestoredHistory {
        truncated: start > 0,
        ..RestoredHistory::default()
    };
    let mut lines = bytes.split(|byte| *byte == b'\n');
    // The seek can land inside a line. That fragment is not a record.
    if start > 0 {
        lines.next();
    }
    let mut records = Vec::new();
    for line in lines {
        let Ok(value) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        // The parent chain also holds custom, model and thinking entries.
        if value["type"] != "session" && value["id"].as_str().is_some() {
            records.push(value);
        }
    }
    for value in active_branch(&records) {
        if value["type"] != "message" {
            continue;
        }
        let message = &value["message"];
        let id = value["id"].as_str().map(str::to_string);
        let text = message_text(&message["content"]);
        match message["role"].as_str() {
            Some("user") if !text.is_empty() => {
                let (text, images) = split_images(&text);
                history.turns.push(RestoredTurn {
                    id: id.clone(),
                    items: vec![RestoredItem::User {
                        id,
                        text: Some(typed_prompt(text).into()),
                        images,
                    }],
                });
            }
            Some("assistant") if !text.is_empty() => {
                if let Some(turn) = history.turns.last_mut() {
                    turn.items.push(RestoredItem::Agent { id, text });
                }
            }
            _ => {}
        }
    }
    Ok(history)
}

/// Sessions are append-only trees. The last message is the active tip; siblings off that path were abandoned.
fn active_branch(records: &[Value]) -> Vec<&Value> {
    let Some(last) = records.last() else {
        return Vec::new();
    };
    if last["parentId"].as_str().is_none()
        && records.iter().all(|record| record["parentId"].is_null())
    {
        return records.iter().collect();
    }
    let by_id: std::collections::HashMap<&str, &Value> = records
        .iter()
        .filter_map(|record| record["id"].as_str().map(|id| (id, record)))
        .collect();
    let mut path = Vec::new();
    let mut current = last["id"].as_str();
    while let Some(id) = current {
        let Some(record) = by_id.get(id) else { break };
        path.push(*record);
        current = record["parentId"].as_str();
        if path.len() > records.len() {
            break;
        }
    }
    path.reverse();
    path
}

fn message_text(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.to_string();
    }
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("")
}

pub(super) fn preview(id: &str, history: &RestoredHistory) -> SessionPreview {
    let mut preview = SessionPreview {
        session_id: id.into(),
        prompt: String::new(),
        response: String::new(),
    };
    if let Some(turn) = history.turns.last() {
        for item in &turn.items {
            match item {
                RestoredItem::User {
                    text: Some(text), ..
                } => preview.prompt = text.chars().take(2048).collect(),
                RestoredItem::Agent { text, .. } if preview.response.is_empty() => {
                    preview.response = text.chars().take(2048).collect();
                }
                _ => {}
            }
        }
    }
    preview
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_backend::types::SessionScope;

    fn write_session(root: &Path, cwd: &Path, id: &str, title: &str, user: &str, agent: &str) {
        // Default omp sessions live in a cwd folder. An explicit --session-dir is flat; both are listed.
        let dir = root.join("workspace");
        std::fs::create_dir_all(&dir).unwrap();
        let body = format!(
            "{{\"type\":\"session\",\"id\":\"{id}\",\"cwd\":{cwd},\"title\":\"{title}\"}}\n\
             not json\n\
             {{\"type\":\"message\",\"id\":\"u1\",\"message\":{{\"role\":\"user\",\"content\":\"{user}\"}}}}\n\
             {{\"type\":\"message\",\"id\":\"a1\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":\"{agent}\"}}]}}}}\n",
            cwd = serde_json::to_string(&cwd.to_string_lossy()).unwrap(),
        );
        std::fs::write(dir.join(format!("2026-01-01_{id}.jsonl")), body).unwrap();
    }

    #[test]
    fn history_lists_this_workspace_and_ignores_another() {
        let root = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let id = "11111111-1111-4111-8111-111111111111";
        let foreign = "22222222-2222-4222-8222-222222222222";
        write_session(root.path(), cwd.path(), id, "local", "hello", "world");
        write_session(root.path(), other.path(), foreign, "away", "no", "no");

        for scope in [SessionScope::Workspace, SessionScope::All] {
            let page = sessions(
                root.path(),
                SessionQuery {
                    cwd: cwd.path().to_path_buf(),
                    scope,
                    query: String::new(),
                    exclude_session_id: None,
                    search_contents: false,
                },
            )
            .unwrap();
            assert_eq!(page.sessions.len(), 1, "{scope:?}");
            assert_eq!(page.sessions[0].id, id);
            assert_eq!(page.sessions[0].label, "local");
        }

        let history = read(root.path(), cwd.path(), id).unwrap();
        assert_eq!(history.turns.len(), 1);
        let preview = preview(id, &history);
        assert_eq!(preview.prompt, "hello");
        assert_eq!(preview.response, "world");
        assert!(read(root.path(), other.path(), id).is_err());
        assert!(read(root.path(), cwd.path(), "not-a-session").is_err());
        assert!(!valid_id("11111111-1111-4111-8111-11111111111Z"));
    }

    #[test]
    fn a_long_session_restores_its_latest_exchange() {
        let root = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let id = "33333333-3333-4333-8333-333333333333";
        let dir = root.path().join("workspace");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("2026-01-01_{id}.jsonl"));
        let mut body = format!(
            "{{\"type\":\"session\",\"id\":\"{id}\",\"cwd\":{cwd}}}\n\
             {{\"type\":\"message\",\"id\":\"old\",\"message\":{{\"role\":\"user\",\"content\":\"old\"}}}}\n",
            cwd = serde_json::to_string(&cwd.path().to_string_lossy()).unwrap(),
        );
        let pad = "x".repeat(64 * 1024);
        while body.len() <= SCAN_LIMIT {
            body.push_str(&format!("{{\"type\":\"note\",\"text\":\"{pad}\"}}\n"));
        }
        body.push_str(
            "{\"type\":\"message\",\"id\":\"u2\",\"message\":{\"role\":\"user\",\"content\":\"recent\"}}\n\
             {\"type\":\"message\",\"id\":\"a2\",\"message\":{\"role\":\"assistant\",\"content\":\"now\"}}\n",
        );
        std::fs::write(&path, body).unwrap();

        let history = read(root.path(), cwd.path(), id).unwrap();
        assert!(history.truncated);
        let preview = preview(id, &history);
        assert_eq!(preview.prompt, "recent");
        assert_eq!(preview.response, "now");
    }

    #[test]
    fn a_flat_session_dir_is_listed_and_a_branch_keeps_the_active_path() {
        let root = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let id = "44444444-4444-4444-8444-444444444444";
        let picture = crate::agent_images::absolute("/shot.png");
        let body = format!(
            "{{\"type\":\"session\",\"id\":\"{id}\",\"cwd\":{cwd}}}\n\
             {{\"type\":\"message\",\"id\":\"u1\",\"parentId\":null,\"message\":{{\"role\":\"user\",\"content\":\"first\"}}}}\n\
             {{\"type\":\"message\",\"id\":\"a1\",\"parentId\":\"u1\",\"message\":{{\"role\":\"assistant\",\"content\":\"old answer\"}}}}\n\
             {{\"type\":\"message\",\"id\":\"u2\",\"parentId\":\"u1\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"text\",\"text\":{again}}},{{\"type\":\"image\",\"data\":\"blob:sha256:0\",\"mimeType\":\"image/png\"}}]}}}}\n\
             {{\"type\":\"custom\",\"id\":\"c1\",\"parentId\":\"u2\"}}\n\
             {{\"type\":\"model_change\",\"id\":\"m1\",\"parentId\":\"c1\"}}\n\
             {{\"type\":\"thinking_level_change\",\"id\":\"t1\",\"parentId\":\"m1\"}}\n\
             {{\"type\":\"message\",\"id\":\"a2\",\"parentId\":\"t1\",\"message\":{{\"role\":\"assistant\",\"content\":\"new answer\"}}}}\n",
            cwd = serde_json::to_string(&cwd.path().to_string_lossy()).unwrap(),
            again = Value::from(format!("again\n\n{}", crate::agent_images::source(&picture))),
        );
        std::fs::write(root.path().join(format!("2026-01-01_{id}.jsonl")), body).unwrap();
        let page = sessions(
            root.path(),
            SessionQuery {
                cwd: cwd.path().to_path_buf(),
                scope: SessionScope::Workspace,
                query: String::new(),
                exclude_session_id: None,
                search_contents: false,
            },
        )
        .unwrap();
        assert_eq!(page.sessions.len(), 1);
        let history = read(root.path(), cwd.path(), id).unwrap();
        let preview = preview(id, &history);
        assert_eq!(preview.prompt, "again");
        assert_eq!(preview.response, "new answer");
        assert!(matches!(
            &history.turns.last().unwrap().items[0],
            RestoredItem::User { images, .. } if *images == [picture]
        ));
        assert!(!history
            .turns
            .iter()
            .any(|turn| turn.items.iter().any(|item| {
                matches!(item, RestoredItem::Agent { text, .. } if text == "old answer")
            })));
    }
}
