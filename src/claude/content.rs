//! A user message to Claude Code: its text, then its images.

use std::path::{Path, PathBuf};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};

use super::launch::FRAME_LIMIT;
use crate::images::upload;

const SOURCE: &str = "[Image source: ";

/// The longest reason for leaving out an image, to know how much room it needs.
const LONGEST_REASON: &str = "a reason that is longer than any that can really happen here";

/// Builds a message that Claude Code can read, whatever the images need: they
/// share the room that is left. One that can't be sent is named in the message,
/// because an error here would end the conversation.
pub(super) async fn user_message(
    session: &str,
    id: &str,
    text: String,
    images: Vec<PathBuf>,
) -> Value {
    let message = |content: Value| {
        json!({"type":"user","session_id":session,"parent_tool_use_id":null,
            "uuid":id,"message":{"role":"user","content":content}})
    };
    if images.is_empty() {
        return message(Value::String(text));
    }
    let text = json!({"type":"text","text":text});
    // The note about an image is longer than what surrounds its data.
    let notes: Vec<_> = images
        .iter()
        .map(|path| note(path, LONGEST_REASON))
        .collect();
    let sources: Vec<_> = images.iter().map(|path| source_part(path)).collect();
    let used = message(json!([text, sources, notes])).to_string().len();
    let images = tokio::task::spawn_blocking(move || image_parts(&images, used))
        .await
        .unwrap_or_default();
    message(std::iter::once(text).chain(images).collect())
}

fn image_parts(paths: &[PathBuf], used: usize) -> Vec<Value> {
    // Base64 turns three bytes into four, and fills up the last four.
    let filling = 4 * paths.len();
    let room = FRAME_LIMIT.saturating_sub(used + filling + 1) / 4 * 3;
    upload::prepare(paths, room)
        .into_iter()
        .zip(paths)
        .flat_map(|(upload, path)| {
            let image = match upload {
                Ok(image) => json!({"type":"image","source":{
                    "type":"base64",
                    "media_type":image.media_type,
                    "data":STANDARD.encode(image.bytes),
                }}),
                Err(reason) => note(path, &reason),
            };
            [source_part(path), image]
        })
        .collect()
}

/// Tells Claude which file it sees, and Red which one to show when the
/// conversation is resumed.
fn source_part(path: &Path) -> Value {
    json!({"type":"text","text":format!("{SOURCE}{}]", path.display())})
}

/// The files that `source_part` named in a message.
pub(super) fn image_files(content: &Value) -> Vec<PathBuf> {
    text_parts(content).filter_map(image_file).collect()
}

/// The image file that a call of the Read tool opens.
pub(super) fn picture_read(input: &Value) -> Option<PathBuf> {
    let path = PathBuf::from(input["file_path"].as_str()?);
    (path.is_absolute() && crate::agent_images::is_image_name(&path)).then_some(path)
}

/// What a message says besides naming its image files.
pub(super) fn message_text(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.to_string();
    }
    text_parts(content)
        .filter(|text| image_file(text).is_none())
        .collect::<Vec<_>>()
        .join("\n")
}

fn text_parts(content: &Value) -> impl Iterator<Item = &str> {
    let parts = content.as_array().into_iter().flatten();
    parts
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str())
}

fn image_file(text: &str) -> Option<PathBuf> {
    let path = PathBuf::from(text.strip_prefix(SOURCE)?.strip_suffix(']')?);
    path.is_absolute().then_some(path)
}

fn note(path: &Path, reason: &str) -> Value {
    json!({"type":"text","text":format!(
        "(The image {} could not be attached: {reason})",
        path.display()
    )})
}

/// Copies a transcript without its image data, so that a few pictures don't
/// use up the part of a conversation that Red reads.
#[derive(Default)]
pub(super) struct WithoutImageData {
    /// How much of `KEY` the last bytes match.
    matched: usize,
    skipping: bool,
}

impl WithoutImageData {
    const KEY: &'static [u8] = br#""data":""#;

    pub(super) fn copy(&mut self, bytes: &[u8], out: &mut Vec<u8>) {
        for &byte in bytes {
            if self.skipping {
                // Base64 has no escapes, so what remains is valid JSON.
                if byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'=') {
                    continue;
                }
                self.skipping = false;
            }
            out.push(byte);
            self.matched = if byte == Self::KEY[self.matched] {
                self.matched + 1
            } else {
                usize::from(byte == Self::KEY[0])
            };
            if self.matched == Self::KEY.len() {
                self.matched = 0;
                self.skipping = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn content(text: &str, images: Vec<PathBuf>) -> Value {
        let mut message = user_message("session", "id", text.to_string(), images).await;
        message["message"]["content"].take()
    }

    #[tokio::test]
    async fn images_follow_the_text_and_a_missing_one_is_named() {
        assert_eq!(content("look", Vec::new()).await, json!("look"));

        let dir = tempfile::tempdir().unwrap();
        let picture = crate::agent_images::save_pasted(dir.path(), 1, 1, &[1, 2, 3, 255]).unwrap();
        let missing = dir.path().join("missing.png");
        let files = vec![picture.clone(), missing];
        let content = content("look", files.clone()).await;
        assert_eq!(image_files(&content), files);
        assert!(message_text(&content).starts_with("look\n(The image "));
        let source = format!("[Image source: {}]", picture.display());
        let data = STANDARD.encode(std::fs::read(picture).unwrap());
        assert_eq!(content[0], json!({"type":"text","text":"look"}));
        assert_eq!(content[1], json!({"type":"text","text":source}));
        assert_eq!(
            content[2],
            json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":data}})
        );
        let note = content[4]["text"].as_str().unwrap();
        assert!(note.ends_with("missing.png could not be attached: not found)"));
    }

    #[tokio::test]
    async fn several_large_images_stay_below_the_limit_of_one_message() {
        let dir = tempfile::tempdir().unwrap();
        // Each of them is below the limit for one image, but not all together.
        let bytes = upload::tests::noise(900, 255);
        assert!((2_400_000..3_500_000).contains(&bytes.len()));
        let images: Vec<_> = (0..3)
            .map(|index| dir.path().join(format!("{index}.png")))
            .collect();
        for path in &images {
            std::fs::write(path, &bytes).unwrap();
        }
        let text = "\"quoted\"\n".repeat(50_000);
        let message = user_message("session", "id", text, images).await;
        let line = crate::claude::launch::frame(&message).unwrap();
        // The room is used, and no image is left out.
        assert!(line.len() > FRAME_LIMIT / 4, "{}", line.len());
        for index in 1..=3 {
            assert_eq!(message["message"]["content"][2 * index]["type"], "image");
        }
    }

    #[tokio::test]
    async fn images_that_find_no_room_are_named() {
        let dir = tempfile::tempdir().unwrap();
        let picture = crate::agent_images::save_pasted(dir.path(), 1, 1, &[1, 2, 3, 255]).unwrap();
        // Room for the texts, whose length depends on the path, for the rest of the
        // message, and for some of the pictures.
        let texts = [source_part(&picture), note(&picture, LONGEST_REASON)];
        let notes = 4 * json!(texts).to_string().len();
        let text = "x".repeat(FRAME_LIMIT - notes - 400);
        let message = user_message("session", "id", text, vec![picture; 4]).await;
        crate::claude::launch::frame(&message).unwrap();
        assert_eq!(message["message"]["content"][2]["type"], "image");
        let last = message["message"]["content"][8]["text"].as_str().unwrap();
        assert!(last.ends_with("too many images in one message)"), "{last}");
    }

    #[test]
    fn a_transcript_loses_only_its_image_data() {
        let line = json!({"content":[
            {"type":"text","text":"say \"data\":\"QUJD\" and data"},
            {"type":"image","source":{"data":"QUJD+/==","type":"base64"}},
            {"data":"a \"quoted\" note"},
            {"data":7}
        ]})
        .to_string();
        for chunk in [1, 3, 7, line.len()] {
            let mut filter = WithoutImageData::default();
            let mut out = Vec::new();
            for bytes in line.as_bytes().chunks(chunk) {
                filter.copy(bytes, &mut out);
            }
            let kept: Value = serde_json::from_slice(&out).unwrap();
            assert_eq!(kept["content"][0]["text"], "say \"data\":\"QUJD\" and data");
            assert_eq!(kept["content"][1]["source"]["data"], "");
            assert_eq!(kept["content"][3]["data"], 7);
        }
    }
}
