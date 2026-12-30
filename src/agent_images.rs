//! Images in a message to an agent.
//!
//! The text of a message is the only truth: it names an image as `[Image #1]`,
//! and the number leads to a file. Drafts, queued messages and messages that
//! come back after an agent was lost therefore keep their images as plain text.

use std::{
    borrow::Cow,
    collections::HashMap,
    ops::Range,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::Context as _;
use image::ImageEncoder as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::{images::store, private_storage};

const PREFIX: &str = "[Image #";
const SOURCE: &str = "[Image source: ";
/// How many numbers a restored conversation may skip at once.
const MAX_GAP: usize = 100;

fn reference(number: usize) -> String {
    format!("{PREFIX}{number}]")
}

/// The files behind the image numbers. A number never changes its file, so a
/// message that waits in a queue can't end up with another picture.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct AttachedImages {
    /// Image 1 comes first. A number without a file stays without one.
    files: Vec<Option<PathBuf>>,
}

impl AttachedImages {
    /// Returns the reference to put into the text. A file that is already
    /// attached keeps its number.
    pub(crate) fn attach(&mut self, file: PathBuf) -> String {
        let index = self
            .files
            .iter()
            .position(|known| known.as_ref() == Some(&file))
            .unwrap_or_else(|| {
                self.files.push(Some(file));
                self.files.len() - 1
            });
        reference(index + 1)
    }

    /// The images that `text` refers to, each once, in the order of the text.
    pub(crate) fn in_text(&self, text: &str) -> Vec<AttachedImage<'_>> {
        let mut images: Vec<AttachedImage<'_>> = Vec::new();
        for reference in references(text) {
            if let Some(file) = self.file(reference.number) {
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

    /// The reference around the character at `range`, which goes as a whole.
    pub(crate) fn reference_at(&self, text: &str, range: &Range<usize>) -> Option<Range<usize>> {
        self.known_references(text)
            .find(|found| found.start < range.end && range.start < found.end)
    }

    /// What is left of references that an edit deleted only in part, as a range
    /// of `after`.
    pub(crate) fn leftovers(&self, before: &str, after: &str) -> Option<Range<usize>> {
        let mut cuts = Vec::new();
        // Between two references that begin alike, one text can come from
        // several deletions. If one of them deletes only whole references, that
        // is what the user did.
        for deleted in deleted_ranges(before, after) {
            let mut left = deleted.start..deleted.start;
            for found in self.known_references(before) {
                if found.start < deleted.end && deleted.start < found.end {
                    left.start = left.start.min(found.start);
                    left.end += found.end.saturating_sub(deleted.end);
                }
            }
            if left.is_empty() {
                return None;
            }
            cuts.push(left);
        }
        cuts.into_iter().next()
    }

    fn known_references<'a>(&'a self, text: &'a str) -> impl Iterator<Item = Range<usize>> + 'a {
        references(text)
            .filter(|reference| self.file(reference.number).is_some())
            .map(|reference| reference.range)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub(crate) fn files(&self) -> impl Iterator<Item = &Path> {
        self.files.iter().flatten().map(PathBuf::as_path)
    }

    fn file(&self, number: usize) -> Option<&Path> {
        self.files.get(number.checked_sub(1)?)?.as_deref()
    }

    /// Takes in the files of a message from an earlier session and returns its
    /// text. Its images keep their numbers, unless those already mean another
    /// file. `files` are in the order in which the text names them.
    pub(crate) fn adopt(&mut self, text: &str, files: &[PathBuf]) -> String {
        let mut numbers: Vec<usize> = Vec::new();
        for reference in references(text) {
            if !numbers.contains(&reference.number) {
                numbers.push(reference.number);
            }
        }
        // With fewer files than names, nobody can tell which names had one.
        let clear = files.len() >= numbers.len();
        let (named, others) = files.split_at(if clear { numbers.len() } else { 0 });
        let mut named: Vec<_> = numbers
            .into_iter()
            .enumerate()
            .map(|(index, number)| (number, named.get(index)))
            .collect();
        // From low to high, so that each finds its own number free.
        named.sort_unstable();
        let renamed: HashMap<usize, String> = named
            .into_iter()
            .map(|(number, file)| {
                let name = match file {
                    Some(file) => self.adopt_as(number, file),
                    None => self.adopt_without_file(number),
                };
                (number, name)
            })
            .collect();
        let mut adopted = String::with_capacity(text.len());
        let mut copied = 0;
        for reference in references(text) {
            adopted.push_str(&text[copied..reference.range.start]);
            adopted.push_str(&renamed[&reference.number]);
            copied = reference.range.end;
        }
        adopted.push_str(&text[copied..]);
        // Other programs send images that the text doesn't name.
        for file in others {
            if !adopted.is_empty() {
                adopted.push(' ');
            }
            adopted.push_str(&self.attach(file.clone()));
        }
        adopted
    }

    /// Keeps the numbers that a sent message names without a file away from later
    /// images.
    pub(crate) fn settle(&mut self, text: &str) {
        for reference in references(text) {
            if self.is_unused(reference.number) {
                self.files.resize(reference.number, None);
            }
        }
    }

    fn adopt_as(&mut self, number: usize, file: &Path) -> String {
        if self.file(number) == Some(file) {
            return reference(number);
        }
        if self.is_unused(number) && !self.files().any(|known| known == file) {
            self.files.resize(number, None);
            self.files[number - 1] = Some(file.to_path_buf());
            return reference(number);
        }
        self.attach(file.to_path_buf())
    }

    /// A name that finds no picture, now or later.
    fn adopt_without_file(&mut self, number: usize) -> String {
        if self.is_unused(number) {
            self.files.resize(number, None);
        } else if self.file(number).is_some() {
            self.files.push(None);
            return reference(self.files.len());
        }
        reference(number)
    }

    /// Whether `number` is beyond the others, which may belong to a name without
    /// a file. One that someone typed can be far beyond any real one.
    fn is_unused(&self, number: usize) -> bool {
        (1..=MAX_GAP).contains(&number.saturating_sub(self.files.len()))
    }
}

/// The parts of `before` that can be missing in `after`, if nothing else changed.
fn deleted_ranges(before: &str, after: &str) -> Vec<Range<usize>> {
    let Some(length) = before.len().checked_sub(after.len()).filter(|n| *n > 0) else {
        return Vec::new();
    };
    let same_start = before
        .bytes()
        .zip(after.bytes())
        .take_while(|(old, new)| old == new)
        .count();
    let same_end = before
        .bytes()
        .rev()
        .zip(after.bytes().rev())
        .take_while(|(old, new)| old == new)
        .count();
    (after.len() - same_end..=same_start)
        .map(|start| start..start + length)
        .filter(|range| before.is_char_boundary(range.start) && before.is_char_boundary(range.end))
        .collect()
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

/// Markdown that shows an image file in a conversation.
pub(crate) fn markdown(path: &Path) -> String {
    let mut words = String::new();
    for character in path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
    {
        if "\\`*_~[]<&!".contains(character) {
            words.push('\\');
        }
        words.push(if character.is_control() {
            ' '
        } else {
            character
        });
    }
    let mut target = String::new();
    for character in path.to_string_lossy().chars() {
        if "%<>\\&".contains(character) || character.is_control() {
            let mut bytes = [0; 4];
            for byte in character.encode_utf8(&mut bytes).bytes() {
                target.push_str(&format!("%{byte:02X}"));
            }
        } else {
            target.push(character);
        }
    }
    format!("![{words}](<{target}>)")
}

/// `/a/b` as an absolute path of this system, which is `C:\a\b` on Windows.
#[cfg(test)]
pub(crate) fn absolute(path: &str) -> PathBuf {
    if cfg!(windows) {
        format!("C:{}", path.replace('/', "\\")).into()
    } else {
        path.into()
    }
}

/// Tells the model which file it sees, and Red which one to show when the
/// conversation is restored.
pub(crate) fn source(path: &Path) -> String {
    format!("{SOURCE}{}]", path.display())
}

/// The file that `source` named.
pub(crate) fn source_file(text: &str) -> Option<PathBuf> {
    let path = PathBuf::from(text.strip_prefix(SOURCE)?.strip_suffix(']')?);
    path.is_absolute().then_some(path)
}

/// Tells the model about an image that it does not get.
pub(crate) fn not_attached(path: &Path, reason: &str) -> String {
    format!(
        "(The image {} could not be attached: {reason})",
        path.display()
    )
}

/// Whether Red can show a file, by its name.
pub(crate) fn is_image_name(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            ["png", "jpg", "jpeg", "gif"]
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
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
    let path = crate::utils::expand_user_path(&path).ok()?;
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

/// Removes pictures that were pasted long ago, except those still in `keep`. A
/// conversation that shows one later names it instead.
pub(crate) fn remove_old(directory: &Path, age: Duration, keep: &[PathBuf]) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let old = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .is_ok_and(|modified| modified.elapsed().is_ok_and(|elapsed| elapsed >= age));
        let pasted = path.extension().is_some_and(|extension| extension == "png");
        if old && pasted && !keep.contains(&path) {
            let _ = std::fs::remove_file(path);
        }
    }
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
    fn deleting_a_piece_of_a_reference_takes_all_of_it() {
        let mut images = AttachedImages::default();
        images.attach("/a.png".into());
        images.attach("/b.png".into());
        let text = "é [Image #1][Image #2] and [Image #7]";
        assert_eq!(&text[3..13], "[Image #1]");
        assert_eq!(images.reference_at(text, &(12..13)), Some(3..13));
        assert_eq!(images.reference_at(text, &(3..4)), Some(3..13));
        assert_eq!(images.reference_at(text, &(2..3)), None);
        let unknown = text.len() - 1..text.len();
        assert_eq!(images.reference_at(text, &unknown), None);

        // Any edit that leaves pieces, such as deleting a word.
        for (deleted, cleaned) in [
            (12..13, "é [Image #2] and [Image #7]"),
            (0..5, "[Image #2] and [Image #7]"),
            (8..15, "é  and [Image #7]"),
            (0..3, "[Image #1][Image #2] and [Image #7]"),
            (3..13, "é [Image #2] and [Image #7]"),
        ] {
            let mut after = text.to_string();
            after.replace_range(deleted.clone(), "");
            if let Some(left) = images.leftovers(text, &after) {
                after.replace_range(left, "");
            }
            assert_eq!(after, cleaned, "{deleted:?}");
        }
        assert_eq!(images.leftovers("[Image #1]", "[Image #1]x"), None);
        assert_eq!(images.leftovers("[Image #1]", "other"), None);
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

    #[test]
    fn a_restored_message_keeps_its_numbers_unless_they_are_taken() {
        let file = |name: &str| PathBuf::from(name);
        let mut images = AttachedImages::default();
        let text = "see [Image #2] and [Image #4], again [Image #2]";
        let files = [file("/two"), file("/four")];
        assert_eq!(images.adopt(text, &files), text);
        assert_eq!(images.adopt(text, &files), text, "the second time as well");
        let shown = |images: &AttachedImages, text: &str| -> Vec<PathBuf> {
            let named = images.in_text(text).into_iter();
            named.map(|image| image.file.to_path_buf()).collect()
        };
        assert_eq!(shown(&images, text), files);
        assert_eq!(images.attach(file("/new")), "[Image #5]");

        // Another conversation used the same number for another file.
        let other = images.adopt("[Image #2] or [Image #6]", &[file("/x"), file("/two")]);
        assert_eq!(other, "[Image #6] or [Image #2]");
        assert_eq!(shown(&images, &other), [file("/x"), file("/two")]);

        // Without a name in the text, and with one that is only text.
        assert_eq!(images.adopt("hi", &[file("/y")]), "hi [Image #7]");
        assert_eq!(images.adopt("[Image #1]", &[]), "[Image #1]");
        assert!(shown(&images, "[Image #1]").is_empty());
        let far = images.adopt("[Image #999999999]", &[file("/z")]);
        assert_eq!(far, "[Image #8]");
    }

    #[test]
    fn the_markdown_of_a_file_leads_back_to_it() {
        use crate::{images::ImageSource, ui::pictures::markdown_files};
        for path in [
            "/a/shot.png",
            "/a b/we [ird] <name> (1) 100%20 *x*.png",
            "/a/line\nbreak & é.png",
        ] {
            let path = absolute(path);
            assert_eq!(
                markdown_files(&markdown(&path), &absolute("/")),
                [ImageSource::File(path)]
            );
        }
    }

    #[test]
    fn a_picture_is_described_by_the_name_of_its_file() {
        use pulldown_cmark::{Event, Parser};
        for name in [
            "login_page.png",
            "_a_ *b* ~~c~~ `d` [e](f) ![g] <h> &amp; i\\_j 100%5F.png",
        ] {
            let path = Path::new("/a").join(name);
            // A backslash starts a new folder on Windows.
            let name = path.file_name().unwrap().to_str().unwrap();
            let markdown = markdown(&path);
            let options = crate::ui::markdown::markdown_options();
            let words: String = Parser::new_ext(&markdown, options)
                .filter_map(|event| match event {
                    Event::Text(text) => Some(text.into_string()),
                    Event::Code(code) => Some(format!("code {code}")),
                    _ => None,
                })
                .collect();
            assert_eq!(words, name, "{markdown}");
        }
    }

    #[test]
    fn a_restored_name_without_a_file_never_finds_one() {
        let file = |name: &str| PathBuf::from(name);
        let mut images = AttachedImages::default();
        images.attach(file("/mine"));
        // The number is taken, is the next one, or is one that a later message uses.
        let old = images.adopt("see [Image #1], [Image #2] and [Image #4]", &[]);
        let later = images.adopt("[Image #4]", &[file("/later")]);
        for number in 0..5 {
            images.attach(file(&format!("/new {number}")));
        }
        assert!(images.in_text(&old).is_empty(), "{old}");
        assert_eq!(images.in_text(&later)[0].file, Path::new("/later"));

        // The same for a message that was sent just now.
        let next = images.files.len() + 2;
        let sent = format!("see {}", reference(next));
        images.settle(&sent);
        images.attach(file("/next"));
        images.attach(file("/after"));
        assert!(images.in_text(&sent).is_empty());

        // Nobody can tell which of the two names had the file.
        let unclear = images.adopt("like [Image #7]: [Image #1]", &[file("/one")]);
        let shown = images.in_text(&unclear);
        assert_eq!(shown.len(), 1, "{unclear}");
        assert_eq!(shown[0].file, Path::new("/one"));
        assert!(unclear.ends_with(&format!(" {}", reference(shown[0].number))));
    }

    #[test]
    fn old_pastes_go_unless_a_draft_still_has_them() {
        let dir = tempfile::tempdir().unwrap();
        let kept = save_pasted(dir.path(), 2, 1, &[9; 8]).unwrap();
        let old = save_pasted(dir.path(), 1, 2, &[9; 8]).unwrap();
        std::fs::write(dir.path().join("notes.txt"), "mine").unwrap();
        remove_old(dir.path(), Duration::from_secs(3600), &[]);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);
        remove_old(dir.path(), Duration::ZERO, std::slice::from_ref(&kept));
        assert!(kept.exists() && !old.exists());
        assert!(dir.path().join("notes.txt").exists());
    }
}
