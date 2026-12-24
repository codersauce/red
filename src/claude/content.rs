//! The content of a user message: its text, then its images.

use std::path::PathBuf;

use base64::Engine as _;
use serde_json::{json, Value};

use crate::images::upload;

/// Text alone stays a plain string. An image that can't be read is named in the
/// message, because an error here would end the conversation.
pub(super) async fn user_content(text: String, images: Vec<PathBuf>) -> Value {
    if images.is_empty() {
        return Value::String(text);
    }
    let prepared = tokio::task::spawn_blocking(move || {
        images
            .iter()
            .map(|path| image_part(path))
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    std::iter::once(json!({"type":"text","text":text}))
        .chain(prepared)
        .collect()
}

fn image_part(path: &std::path::Path) -> Value {
    match upload::prepare(path) {
        Ok(image) => json!({"type":"image","source":{
            "type":"base64",
            "media_type":image.media_type,
            "data":base64::engine::general_purpose::STANDARD.encode(image.bytes),
        }}),
        Err(reason) => json!({"type":"text","text":format!(
            "(The image {} could not be attached: {reason})",
            path.display()
        )}),
    }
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

    #[tokio::test]
    async fn images_follow_the_text_and_a_missing_one_is_named() {
        let text = || "look".to_string();
        assert_eq!(user_content(text(), Vec::new()).await, json!("look"));

        let dir = tempfile::tempdir().unwrap();
        let picture = crate::agent_images::save_pasted(dir.path(), 1, 1, &[1, 2, 3, 255]).unwrap();
        let missing = dir.path().join("missing.png");
        let content = user_content(text(), vec![picture.clone(), missing]).await;
        let data =
            base64::engine::general_purpose::STANDARD.encode(std::fs::read(picture).unwrap());
        assert_eq!(content[0], json!({"type":"text","text":"look"}));
        assert_eq!(
            content[1],
            json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":data}})
        );
        let note = content[2]["text"].as_str().unwrap();
        assert!(note.ends_with("missing.png could not be attached: not found)"));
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
