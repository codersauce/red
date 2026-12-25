//! Read a bounded view of Claude's workspace transcript. Never resume a
//! foreign session or reconstruct a prompt from tool results or attachments.

use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use anyhow::{ensure, Context, Result};
use serde_json::Value;
use uuid::Uuid;

use super::content::{image_files, message_text, picture_read};
use crate::{
    agent_backend::types::{
        RestoredHistory, RestoredItem, RestoredTurn, SessionPage, SessionPreview, SessionQuery,
        SessionSummary,
    },
    agent_conversation::typed_prompt,
    agent_tools::presentation::label,
    private_storage,
};

/// How much of a conversation is read, without its image data.
const SCAN_LIMIT: usize = 4 * 1024 * 1024;
/// How much of a file is looked at to find that.
const FILE_LIMIT: u64 = 64 * 1024 * 1024;
const LIST_LIMIT: usize = 100;

fn display_workspace(workspace: &Path) -> String {
    let text = workspace.to_string_lossy();
    #[cfg(windows)]
    if let Some(path) = text.strip_prefix(r"\\?\") {
        return path
            .strip_prefix(r"UNC\")
            .map_or_else(|| path.to_owned(), |server| format!(r"\\{server}"));
    }
    text.into_owned()
}

fn project_path(config: &Path, workspace: &Path) -> Result<PathBuf> {
    // The CLI replaces non-alphanumerics with '-' in project names. Compare
    // the recorded cwd as well because distinct root paths can map to one name.
    let root = display_workspace(workspace);
    let key: String = root
        .encode_utf16()
        .map(|ch| match u8::try_from(ch) {
            Ok(c) if c.is_ascii_alphanumeric() => c as char,
            _ => '-',
        })
        .collect();
    let projects = config.join("projects");
    let dir = if key.len() > 200 {
        let prefix = &key[..200];
        let mut found = fs::read_dir(&projects)?
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with(prefix));
        let path = found
            .next()
            .context("Claude Code project not found")?
            .path();
        ensure!(found.next().is_none(), "Ambiguous Claude Code project");
        path
    } else {
        projects.join(key)
    };
    ensure!(
        fs::symlink_metadata(&projects)?.is_dir() && fs::symlink_metadata(&dir)?.is_dir(),
        "Invalid Claude Code project directory"
    );
    Ok(dir)
}

pub(super) fn valid_id(id: &str) -> bool {
    Uuid::parse_str(id).is_ok_and(|u| u.to_string() == id)
}

fn belongs_to(line: &Value, cwd: &Path, id: &str, entrypoint: &str) -> bool {
    (line["entrypoint"] == entrypoint
        || (entrypoint == "red" && line["entrypoint"] == "red-native"))
        && line["sessionId"] == id
        && line["cwd"].as_str().is_some_and(|v| {
            Path::new(v) == cwd || Path::new(v) == Path::new(&display_workspace(cwd))
        })
}

fn open(project: &Path, cwd: &Path, id: &str, entrypoint: &str) -> Result<(fs::File, String)> {
    ensure!(valid_id(id), "Invalid Claude session ID");
    let mut file =
        private_storage::open_regular(&project.join(format!("{id}.jsonl")), "Claude transcript")?;
    // Browsing titles should not read entire conversations. Stop as soon as
    // the first main-session user record identifies the origin and workspace.
    let mut title = None;
    for line in BufReader::new((&mut file).take(FILE_LIMIT)).split(b'\n') {
        let Ok(first) = serde_json::from_slice::<Value>(&line?) else {
            continue;
        };
        if first["type"] == "user" && first["isSidechain"] != true && first["isMeta"] != true {
            ensure!(
                belongs_to(&first, cwd, id, entrypoint),
                "Claude conversation does not belong to Red in this workspace"
            );
            title = Some(label(
                typed_prompt(&message_text(&first["message"]["content"])),
                100,
            ));
            break;
        }
    }
    Ok((file, title.context("Claude transcript has no user turn")?))
}

pub(super) fn read(
    config: &Path,
    cwd: &Path,
    id: &str,
    entrypoint: &str,
) -> Result<RestoredHistory> {
    let (file, _) = open(&project_path(config, cwd)?, cwd, id, entrypoint)?;
    read_history(file, cwd, id, entrypoint)
}

/// The end of a transcript without image data, and whether its start is missing.
fn read_end(file: &mut fs::File) -> Result<(Vec<u8>, bool)> {
    let len = file.metadata()?.len();
    let mut truncated = len > FILE_LIMIT;
    file.seek(SeekFrom::Start(len.saturating_sub(FILE_LIMIT)))?;
    let mut file = file.take(FILE_LIMIT);
    let mut filter = super::content::WithoutImageData::default();
    let mut chunk = vec![0; 256 * 1024];
    let mut bytes = Vec::new();
    loop {
        let read = file.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        filter.copy(&chunk[..read], &mut bytes);
        // Cut rarely, so that moving the rest to the front stays cheap.
        if bytes.len() > 2 * SCAN_LIMIT {
            bytes.drain(..bytes.len() - SCAN_LIMIT);
            truncated = true;
        }
    }
    if bytes.len() > SCAN_LIMIT {
        bytes.drain(..bytes.len() - SCAN_LIMIT);
        truncated = true;
    }
    Ok((bytes, truncated))
}

fn read_history(
    mut file: fs::File,
    cwd: &Path,
    id: &str,
    entrypoint: &str,
) -> Result<RestoredHistory> {
    let (bytes, truncated) = read_end(&mut file)?;
    let mut history = RestoredHistory {
        truncated,
        turns: Vec::new(),
    };
    let mut lines = bytes.split(|b| *b == b'\n');
    if history.truncated {
        lines.next();
    }
    // Pictures that Claude asked to read, until the result says that it could.
    let mut asked = HashMap::new();
    for line in lines.filter(|l| !l.is_empty()) {
        let Ok(frame) = serde_json::from_slice::<Value>(line) else {
            history.truncated = true;
            continue;
        };
        let kind = frame["type"].as_str().unwrap_or_default();
        if !matches!(kind, "user" | "assistant")
            || frame["isSidechain"] == true
            || frame["isMeta"] == true
        {
            continue;
        }
        ensure!(
            belongs_to(&frame, cwd, id, entrypoint),
            "Claude transcript contains another conversation"
        );
        let content = &frame["message"]["content"];
        let uuid = frame["uuid"].as_str().map(str::to_owned);
        if kind == "user" {
            let mut results = blocks(content, "tool_result").peekable();
            if results.peek().is_some() {
                for result in results {
                    let id = result["tool_use_id"].as_str().unwrap_or_default();
                    let picture = asked.remove(id).filter(|_| result["is_error"] != true);
                    if let Some(turn) = history.turns.last_mut() {
                        turn.items.extend(picture);
                    }
                }
                continue;
            }
            let text = message_text(content);
            if text.starts_with("[Request interrupted by user") {
                continue;
            }
            history.turns.push(RestoredTurn {
                id: uuid.clone(),
                items: vec![RestoredItem::User {
                    id: uuid,
                    text: Some(typed_prompt(&text).into()),
                    images: image_files(content),
                }],
            });
        } else if let Some(turn) = history.turns.last_mut() {
            let text = message_text(content);
            for call in blocks(content, "tool_use").filter(|call| call["name"] == "Read") {
                if let (Some(call_id), Some(path)) =
                    (call["id"].as_str(), picture_read(&call["input"]))
                {
                    let text = crate::agent_images::markdown(&path);
                    let id = uuid.clone();
                    asked.insert(call_id.to_owned(), RestoredItem::Agent { id, text });
                }
            }
            if !text.is_empty() {
                turn.items.push(RestoredItem::Agent { id: uuid, text });
            }
        }
    }
    Ok(history)
}

fn blocks<'a>(content: &'a Value, kind: &'a str) -> impl Iterator<Item = &'a Value> {
    let blocks = content.as_array().into_iter().flatten();
    blocks.filter(move |block| block["type"] == kind)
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
                RestoredItem::Agent { text, .. } => {
                    preview.response = text.chars().take(4096).collect()
                }
                _ => {}
            }
        }
    }
    preview
}

pub(super) fn sessions(
    config: &Path,
    query: SessionQuery,
    entrypoint: &str,
) -> Result<SessionPage> {
    let mut page = SessionPage {
        sessions: Vec::new(),
        more: false,
    };
    let path = match project_path(config, &query.cwd) {
        Ok(dir) => dir,
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound) =>
        {
            return Ok(page)
        }
        Err(e) => return Err(e),
    };
    let mut files = fs::read_dir(&path)?
        .filter_map(|entry| {
            let e = entry.ok()?;
            if !e.file_type().ok()?.is_file() {
                return None;
            }
            let name = e.file_name();
            let id = name.to_str()?.strip_suffix(".jsonl")?;
            if !valid_id(id) || query.exclude_session_id.as_deref() == Some(id) {
                return None;
            }
            let modified = e
                .metadata()
                .ok()?
                .modified()
                .ok()?
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_secs();
            Some((modified, id.to_string()))
        })
        .collect::<Vec<_>>();
    files.sort_unstable_by(|a, b| b.cmp(a));
    let needle = query.query.trim().to_lowercase();
    for (modified, id) in files {
        let Ok((file, heading)) = open(&path, &query.cwd, &id, entrypoint) else {
            continue;
        };
        let mut snippet = String::new();
        if !heading.to_lowercase().contains(&needle) {
            if !query.search_contents {
                continue;
            }
            let Ok(history) = read_history(file, &query.cwd, &id, entrypoint) else {
                continue;
            };
            let matched = history
                .turns
                .iter()
                .flat_map(|t| &t.items)
                .find_map(|item| match item {
                    RestoredItem::User { text: Some(s), .. }
                    | RestoredItem::Agent { text: s, .. }
                        if s.to_lowercase().contains(&needle) =>
                    {
                        Some(label(s, 160))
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
            .map(|v| {
                v.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d")
                    .to_string()
            })
            .unwrap_or_default();
        page.sessions.push(SessionSummary {
            id,
            cwd: query.cwd.to_string_lossy().into_owned(),
            label: heading,
            detail: "Red · Claude Code".into(),
            snippet,
            source: "Red".into(),
            time_group: date,
            is_red: true,
            resumable: true,
            updated_at: modified as i64,
        });
    }
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_backend::types::SessionScope;
    use crate::agent_images::{absolute, markdown};
    use serde_json::json;

    #[test]
    fn a_full_page_of_unrelated_sessions_cannot_hide_a_match() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("projects/workspace");
        fs::create_dir_all(&dir).unwrap();
        // With equal timestamps the IDs sort newest first, too.
        for i in 0..=2 * LIST_LIMIT {
            let id = Uuid::from_u128(i as u128 + 1).to_string();
            let origin = if i > LIST_LIMIT { "cli" } else { "red" };
            let text = if i == 0 { "older match" } else { "recent" };
            let row = json!({"type":"user", "entrypoint":origin, "cwd":"workspace",
                "sessionId":id, "message":{"content":text}});
            fs::write(dir.join(format!("{id}.jsonl")), row.to_string()).unwrap();
        }
        let mut query = SessionQuery {
            cwd: "workspace".into(),
            scope: SessionScope::Red,
            query: "older match".into(),
            exclude_session_id: None,
            search_contents: false,
        };
        let exact = sessions(tmp.path(), query.clone(), "red").unwrap();
        assert_eq!(exact.sessions.len(), 1);
        assert!(!exact.more);
        query.query.clear();
        let all = sessions(tmp.path(), query, "red").unwrap();
        assert_eq!(all.sessions.len(), LIST_LIMIT);
        assert!(all.more);
    }

    #[test]
    fn only_same_workspace_red_turns_can_be_resumed_or_previewed() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Path::new("example-workspace");
        let dir = tmp.path().join("projects/example-workspace");
        fs::create_dir_all(&dir).unwrap();
        let mut good = String::new();
        for (entrypoint, cwd) in [
            ("red", "example-workspace"),
            ("cli", "example-workspace"),
            ("red-native", "example-workspace"),
            ("red", "example/workspace"),
        ] {
            let id = Uuid::new_v4().to_string();
            let record = |kind, content: Value| {
                json!({"type":kind,"entrypoint":entrypoint,
                "cwd":cwd,"sessionId":id,"uuid":"id","message":{"content":content}})
                .to_string()
            };
            fs::write(
                dir.join(format!("{id}.jsonl")),
                [
                    record(
                        "user",
                        json!("Question\n\nActive editor context from file:///test:\nhidden"),
                    ),
                    record("user", json!([{"type":"tool_result","content":"private"}])),
                    record("assistant", json!([{"type":"text","text":"Answer"}])),
                ]
                .join("\n"),
            )
            .unwrap();
            if entrypoint == "red" && cwd == "example-workspace" {
                good = id;
            } else if entrypoint != "red-native" {
                assert!(read(tmp.path(), root, &id, "red").is_err());
            }
        }
        let query = SessionQuery {
            cwd: root.into(),
            scope: SessionScope::Red,
            query: String::new(),
            exclude_session_id: None,
            search_contents: false,
        };
        assert_eq!(
            sessions(tmp.path(), query.clone(), "red-native")
                .unwrap()
                .sessions
                .len(),
            1
        );
        let page = sessions(tmp.path(), query, "red").unwrap();
        assert_eq!(page.sessions.len(), 2);
        assert!(page.sessions.iter().any(|item| item.id == good));
        let history = read(tmp.path(), root, &good, "red").unwrap();
        assert_eq!(history.turns[0].id.as_deref(), Some("id"));
        assert_eq!(
            preview(&good, &history),
            SessionPreview {
                session_id: good,
                prompt: "Question".into(),
                response: "Answer".into()
            }
        );
        assert!(!valid_id("../session"));
        assert!(!valid_id("--resume"));
    }

    #[test]
    fn large_pictures_hide_neither_the_title_nor_the_conversation() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Path::new("example-workspace");
        let dir = tmp.path().join("projects/example-workspace");
        fs::create_dir_all(&dir).unwrap();
        let id = Uuid::new_v4().to_string();
        let record = |kind: &str, content: Value| {
            json!({"type":kind,"entrypoint":"red","cwd":root,"sessionId":id,
                "uuid":"id","message":{"content":content}})
            .to_string()
        };
        let picture = "QUJD".repeat(SCAN_LIMIT / 3);
        let source = format!("[Image source: {}]", absolute("/shot.png").display());
        let lines: Vec<_> = (1..=3)
            .flat_map(|turn| {
                [
                    record(
                        "user",
                        json!([
                            {"type":"text","text":format!("Question {turn} [Image #{turn}]")},
                            {"type":"text","text":source},
                            {"type":"image","source":{"type":"base64",
                                "media_type":"image/png","data":picture}}
                        ]),
                    ),
                    record(
                        "assistant",
                        json!([
                            {"type":"text","text":format!("Answer {turn}")},
                            {"type":"tool_use","id":"read","name":"Read",
                                "input":{"file_path":absolute("/b.png")}},
                            {"type":"tool_use","id":"code","name":"Read",
                                "input":{"file_path":absolute("/b.rs")}},
                            {"type":"tool_use","id":"declined","name":"Read",
                                "input":{"file_path":absolute("/c.png")}},
                            {"type":"tool_use","id":"interrupted","name":"Read",
                                "input":{"file_path":absolute("/d.png")}}
                        ]),
                    ),
                    record(
                        "user",
                        json!([
                            {"type":"tool_result","tool_use_id":"declined","is_error":true},
                            {"type":"tool_result","tool_use_id":"code"},
                            {"type":"tool_result","tool_use_id":"read"}
                        ]),
                    ),
                ]
            })
            .collect();
        fs::write(dir.join(format!("{id}.jsonl")), lines.join("\n")).unwrap();

        let history = read(tmp.path(), root, &id, "red").unwrap();
        assert!(!history.truncated);
        assert_eq!(history.turns.len(), 3);
        let RestoredItem::User { text, images, .. } = &history.turns[0].items[0] else {
            panic!("the turn starts with the question");
        };
        assert_eq!(text.as_deref(), Some("Question 1 [Image #1]"));
        assert_eq!(images, &[absolute("/shot.png")]);
        let answers: Vec<_> = history.turns[0].items[1..]
            .iter()
            .map(|item| match item {
                RestoredItem::Agent { text, .. } => text.as_str(),
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(answers, ["Answer 1", &markdown(&absolute("/b.png"))]);
        let (_, title) = open(&dir, root, &id, "red").unwrap();
        assert_eq!(title, "Question 1 [Image #1]");
    }
}
