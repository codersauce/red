//! Images in a message to an agent.
//!
//! The text of a message is the only truth: it names an image as `[Image #1]`,
//! and the number leads to a file. Drafts, queued messages and messages that
//! come back after an agent was lost therefore keep their images as plain text.

use std::{
    borrow::Cow,
    ops::Range,
    path::{Path, PathBuf},
};

use anyhow::Context as _;
use image::ImageEncoder as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::{images::store, private_storage};

const PREFIX: &str = "[Image #";

/// The files behind the image numbers. A number never changes its file, so a
/// message that waits in a queue can't end up with another picture.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct AttachedImages {
    files: Vec<PathBuf>,
}

impl AttachedImages {
    /// Returns the reference to put into the text. A file that is already
    /// attached keeps its number.
    pub(crate) fn attach(&mut self, file: PathBuf) -> String {
        let index = self
            .files
            .iter()
            .position(|known| *known == file)
            .unwrap_or_else(|| {
                self.files.push(file);
                self.files.len() - 1
            });
        format!("{PREFIX}{}]", index + 1)
    }

    /// The images that `text` refers to, each once, in the order of the text.
    pub(crate) fn in_text(&self, text: &str) -> Vec<AttachedImage<'_>> {
        let mut images: Vec<AttachedImage<'_>> = Vec::new();
        for reference in references(text) {
            let file = reference
                .number
                .checked_sub(1)
                .and_then(|index| self.files.get(index));
            if let Some(file) = file {
                if !images.iter().any(|image| image.number == reference.number) {
                    images.push(AttachedImage {
                        number: reference.number,
                        file,
                    });
                }
            }
        }
        images
    }

    /// The reference that `range` of `text` touches only in part, so that
    /// deleting a piece of it can delete all of it.
    pub(crate) fn cut_reference(&self, text: &str, range: &Range<usize>) -> Option<Range<usize>> {
        references(text)
            .filter(|reference| (1..=self.files.len()).contains(&reference.number))
            .map(|reference| reference.range)
            .find(|found| {
                let overlaps = found.start < range.end && range.start < found.end;
                overlaps && !(range.start <= found.start && found.end <= range.end)
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AttachedImage<'a> {
    pub number: usize,
    pub file: &'a Path,
}

struct Reference {
    number: usize,
    range: Range<usize>,
}

fn references(text: &str) -> impl Iterator<Item = Reference> + '_ {
    text.match_indices(PREFIX).filter_map(|(start, _)| {
        let digits = start + PREFIX.len();
        let end = digits + text[digits..].find(']')?;
        let number = &text[digits..end];
        // `parse` alone would also take "+1".
        if !number.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        Some(Reference {
            number: number.parse().ok()?,
            range: start..end + 1,
        })
    })
}

/// The image file that a paste names, if it names nothing else. Terminals paste
/// a dropped file as a quoted path, an escaped path or a `file://` link.
pub(crate) fn pasted_image_file(text: &str) -> Option<PathBuf> {
    let text = text.trim();
    if text.is_empty() || text.contains(['\n', '\r']) {
        return None;
    }
    let quoted = ['\'', '"']
        .into_iter()
        .find_map(|quote| text.strip_prefix(quote)?.strip_suffix(quote));
    let path = if text.starts_with("file://") {
        Cow::Owned(crate::lsp::file_path(text).ok()?)
    } else if let Some(quoted) = quoted {
        Cow::Borrowed(quoted)
    } else if cfg!(windows) {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(without_escapes(text))
    };
    let path = PathBuf::from(crate::utils::expand_user_path(&path).ok()?);
    (path.is_absolute() && path.is_file() && store::file_size(&path).is_ok()).then_some(path)
}

/// Removes the backslashes that a shell would need.
fn without_escapes(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        plain.push(match character {
            '\\' => characters.next().unwrap_or('\\'),
            other => other,
        });
    }
    plain
}

/// Saves pasted pixels as a PNG. Agents take files, and the conversation shows
/// the picture again later. Equal pictures share one file.
pub(crate) fn save_pasted(
    directory: &Path,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> anyhow::Result<PathBuf> {
    // The encoder panics on a wrong length instead of returning an error.
    anyhow::ensure!(
        u64::from(width) * u64::from(height) * 4 == rgba.len() as u64,
        "the clipboard holds a damaged image"
    );
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(rgba, width, height, image::ExtendedColorType::Rgba8)
        .context("could not encode the pasted image")?;
    let path = directory.join(format!("{:x}.png", Sha256::digest(&png)));
    private_storage::write_record(&path, "pasted image", &png)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbers(images: &AttachedImages, text: &str) -> Vec<usize> {
        images
            .in_text(text)
            .iter()
            .map(|image| image.number)
            .collect()
    }

    #[test]
    fn the_text_decides_which_images_a_message_has() {
        let mut images = AttachedImages::default();
        assert_eq!(images.attach("/a.png".into()), "[Image #1]");
        assert_eq!(images.attach("/b.png".into()), "[Image #2]");
        assert_eq!(images.attach("/a.png".into()), "[Image #1]");

        let text = "like [Image #2], not [Image #1] or [Image #2]";
        assert_eq!(numbers(&images, text), [2, 1]);
        assert_eq!(images.in_text(text)[0].file, Path::new("/b.png"));
        for unknown in [
            "",
            "[Image #3]",
            "[Image #0]",
            "[Image #+1]",
            "[Image #]",
            "[Image #1",
            "[Image #99999999999999999999999]",
            "[image #1]",
        ] {
            assert!(numbers(&images, unknown).is_empty(), "{unknown}");
        }
        assert_eq!(numbers(&images, "[Image #x [Image #1]"), [1]);
    }

    #[test]
    fn a_saved_draft_finds_its_images_again() {
        let mut images = AttachedImages::default();
        images.attach("/a.png".into());
        let saved = serde_json::to_string(&images).unwrap();
        assert_eq!(saved, r#"["/a.png"]"#);
        let restored: AttachedImages = serde_json::from_str(&saved).unwrap();
        assert_eq!(restored, images);
    }

    #[test]
    fn deleting_a_piece_of_a_reference_finds_all_of_it() {
        let mut images = AttachedImages::default();
        images.attach("/a.png".into());
        let text = "é [Image #1] and [Image #7]";
        let whole = 3..13;
        assert_eq!(&text[whole.clone()], "[Image #1]");
        assert_eq!(images.cut_reference(text, &(12..13)), Some(whole.clone()));
        assert_eq!(images.cut_reference(text, &(0..4)), Some(whole.clone()));
        assert_eq!(images.cut_reference(text, &whole), None, "already whole");
        assert_eq!(images.cut_reference(text, &(0..3)), None);
        assert_eq!(images.cut_reference(text, &(13..14)), None);
        assert_eq!(
            images.cut_reference(text, &(26..27)),
            None,
            "not an image, so it is ordinary text"
        );
    }

    #[test]
    fn a_paste_that_is_only_an_image_file_names_it() {
        let dir = tempfile::tempdir().unwrap();
        let picture = save_pasted(dir.path(), 1, 1, &[1, 2, 3, 255]).unwrap();
        let path = dir.path().join("my shot (1).png");
        std::fs::rename(picture, &path).unwrap();
        let name = path.to_str().unwrap();
        let mut pastes = vec![
            format!("'{name}'"),
            format!("\"{name}\"\n"),
            crate::lsp::file_uri(&path).unwrap(),
        ];
        if cfg!(windows) {
            pastes.push(name.to_string());
        } else {
            let escaped = name
                .replace(' ', "\\ ")
                .replace('(', "\\(")
                .replace(')', "\\)");
            pastes.extend([name.to_string(), escaped]);
        }
        for paste in pastes {
            assert_eq!(pasted_image_file(&paste).as_ref(), Some(&path), "{paste}");
        }

        let notes = dir.path().join("notes.png");
        std::fs::write(&notes, "text").unwrap();
        for text in [
            String::new(),
            format!("see '{name}'"),
            format!("'{name}'\n'{name}'"),
            format!("'{}'", notes.display()),
            format!("'{}'", dir.path().display()),
            format!("'{}'", dir.path().join("missing.png").display()),
            "shot.png".to_string(),
            "https://example.com/shot.png".to_string(),
        ] {
            assert_eq!(pasted_image_file(&text), None, "{text}");
        }
    }

    #[test]
    fn pasted_pixels_are_saved_once_and_only_for_the_user() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("agent-images");
        let first = save_pasted(&store, 2, 1, &[9; 8]).unwrap();
        assert_eq!(save_pasted(&store, 2, 1, &[9; 8]).unwrap(), first);
        assert_ne!(save_pasted(&store, 1, 2, &[9; 8]).unwrap(), first);
        assert_eq!(std::fs::read_dir(&store).unwrap().count(), 2);
        let size = store::file_size(&first).unwrap();
        assert_eq!((size.width, size.height), (2, 1));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!((mode(&store), mode(&first)), (0o700, 0o600));
        }
        assert!(save_pasted(&store, 2, 2, &[9; 3]).is_err());
    }
}
