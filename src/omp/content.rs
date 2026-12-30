//! A prompt for oh-my-pi: one text, then its images. The text ends with the names of
//! the image files, so that Red can show them when the conversation is restored.

use std::path::PathBuf;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};

use super::launch::LOGICAL_LIMIT;
use crate::{
    agent_images::{not_attached, source, source_file},
    images::upload,
};

/// Room for what surrounds the data of one image: its file name, and why it is missing.
const AROUND_IMAGE: usize = 16 * 1024;

/// Adds the editor context and the images to a prompt. An image that can't be sent is
/// named in the text, with the reason.
pub(super) async fn message(
    mut text: String,
    context: &str,
    files: Vec<PathBuf>,
) -> (String, Vec<Value>) {
    if files.is_empty() {
        return (text + context, Vec::new());
    }
    let used = json!([text, context]).to_string().len() + files.len() * AROUND_IMAGE;
    let room = LOGICAL_LIMIT.saturating_sub(used) / 4 * 3;
    let paths = files.clone();
    let uploads = tokio::task::spawn_blocking(move || upload::prepare(&paths, room))
        .await
        .unwrap_or_else(|_| vec![Err("could not be read".to_string()); files.len()]);
    let mut images = Vec::new();
    let mut sources = String::from("\n");
    for (file, upload) in files.iter().zip(uploads) {
        match upload {
            Ok(image) => images.push(json!({
                "type": "image",
                "data": STANDARD.encode(image.bytes),
                "mimeType": image.media_type,
            })),
            Err(reason) => {
                text.push('\n');
                text.push_str(&not_attached(file, &reason));
            }
        }
        sources.push('\n');
        sources.push_str(&source(file));
    }
    (text + context + &sources, images)
}

/// Undoes `message` for a restored prompt: its text, and the files of its images.
pub(super) fn split_images(text: &str) -> (&str, Vec<PathBuf>) {
    let mut rest = text;
    let mut files = Vec::new();
    while let Some((before, line)) = rest.rsplit_once('\n') {
        let Some(file) = source_file(line) else {
            break;
        };
        files.push(file);
        rest = before;
    }
    if files.is_empty() {
        return (text, files);
    }
    files.reverse();
    (rest.trim_end_matches('\n'), files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn images_keep_their_real_type_and_a_missing_one_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("photo.JPG");
        image::RgbImage::new(2, 2)
            .save_with_format(&photo, image::ImageFormat::Jpeg)
            .unwrap();
        let files = vec![photo, dir.path().join("missing.png")];
        let (text, images) = message("look".into(), "\n\ncontext", files.clone()).await;
        assert_eq!(images.len(), 1);
        assert_eq!(images[0]["mimeType"], "image/jpeg");
        assert!(text.starts_with("look\n(The image "), "{text}");
        assert!(text.contains("missing.png could not be attached: not found)"));

        let (rest, restored) = split_images(&text);
        assert_eq!(restored, files);
        assert!(rest.ends_with("not found)\n\ncontext"), "{rest}");
    }

    #[tokio::test]
    async fn a_large_image_is_made_smaller_instead_of_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("screenshot.png");
        let bytes = upload::tests::noise(1_200, 255);
        assert!(bytes.len() > 4 * 1024 * 1024);
        std::fs::write(&file, &bytes).unwrap();
        let (text, images) = message("look".into(), "", vec![file.clone()]).await;
        assert_eq!(text, format!("look\n\n{}", source(&file)));
        let sent = images[0]["data"].as_str().unwrap().len();
        assert!((1..bytes.len()).contains(&sent), "{sent}");
    }

    #[test]
    fn a_prompt_without_images_stays_as_it_is() {
        for text in ["look", "look\n", "[Image source: relative.png]", ""] {
            assert_eq!(split_images(text), (text, Vec::new()));
        }
    }
}
