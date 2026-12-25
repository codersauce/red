//! Pictures between the lines of a conversation.
//!
//! The text keeps its line, so selecting, searching and copying work on the
//! words. A picture gets rows of its own below, which the cursor skips. Only
//! local files are shown: a reply must not make Red open a connection.

use std::{
    collections::HashMap,
    path::{Component, Path, PathBuf, Prefix},
};

use pulldown_cmark::{Event, Parser, Tag};

use super::markdown::{
    markdown_options, RenderedTextLine, RenderedTextLineBreak, RenderedTextSpan,
    TextPanelLineSelection,
};
use crate::{
    agent_images::AttachedImages,
    images::{raster, CellPixels, ImageSource, PixelSize},
    unicode_utils::display_width,
};

/// Largest size in cells of a picture in a reply.
pub(crate) const IN_REPLY: (usize, usize) = (80, 16);
/// Largest size in cells of a picture that was sent. Several share a row.
pub(crate) const IN_PROMPT: (usize, usize) = (24, 8);
const GAP: usize = 1;

/// The part of a picture on one row of text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RowPicture {
    pub(crate) source: ImageSource,
    /// Cells between the start of the row and the picture.
    pub(crate) column: usize,
    /// Size of the whole picture in cells.
    pub(crate) cols: u16,
    pub(crate) rows: u16,
    /// This row's position within the picture.
    pub(crate) index: u16,
}

/// A row of a picture at its place on the screen, for the editor to paint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlacedPicture {
    pub(crate) picture: RowPicture,
    pub(crate) x: usize,
    pub(crate) y: usize,
    /// The line of the text where the picture starts.
    pub(crate) first_line: usize,
}

/// What a conversation needs to know to make room for its pictures.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Pictures {
    /// Where relative paths start.
    pub(crate) base: PathBuf,
    /// The files behind names such as `[Image #1]`.
    pub(crate) attached: AttachedImages,
    pub(crate) cell: CellPixels,
    /// Pictures that can be shown. Any other keeps only its text.
    pub(crate) sizes: HashMap<ImageSource, PixelSize>,
}

impl Pictures {
    /// Pictures that a sent message names, such as `[Image #1]`.
    pub(crate) fn in_prompt(&self, text: &str) -> Vec<ImageSource> {
        attached_files(text, &self.attached)
    }

    /// The file behind a Markdown destination, if it can be shown.
    pub(crate) fn in_reply(&self, destination: &str) -> Option<ImageSource> {
        local_file(destination, &self.base).filter(|source| self.sizes.contains_key(source))
    }

    /// Rows for `sources`, next to each other where they fit. Each row starts
    /// with `indent`.
    pub(crate) fn rows(
        &self,
        sources: &[ImageSource],
        indent: &[RenderedTextSpan],
        width: usize,
        (max_cols, max_rows): (usize, usize),
    ) -> Vec<RenderedTextLine> {
        let start = indent.iter().map(|span| display_width(&span.text)).sum();
        let max_cols = max_cols.min(width.saturating_sub(start));
        let mut lines = Vec::new();
        let mut column = start;
        let mut first = 0;
        for source in sources {
            let Some(size) = self.sizes.get(source) else {
                continue;
            };
            // Never larger than its own pixels, so that an icon stays an icon.
            let natural = size.width.div_ceil(u32::from(self.cell.width.max(1)));
            let (cols, rows) = raster::image_cell_grid(
                size.width,
                size.height,
                max_cols.min(natural as usize),
                max_rows,
                self.cell,
            );
            if cols == 0 {
                continue;
            }
            if column + usize::from(cols) > width {
                column = start;
                first = lines.len();
            }
            while lines.len() < first + usize::from(rows) {
                lines.push(RenderedTextLine {
                    spans: indent.to_vec(),
                    break_after: RenderedTextLineBreak::Hard,
                    selection: TextPanelLineSelection::Chrome,
                    copy_source: None,
                    pictures: Vec::new(),
                });
            }
            for index in 0..rows {
                lines[first + usize::from(index)].pictures.push(RowPicture {
                    source: source.clone(),
                    column,
                    cols,
                    rows,
                    index,
                });
            }
            column += usize::from(cols) + GAP;
        }
        lines
    }
}

/// The files that a message names, each once.
pub(crate) fn attached_files(text: &str, attached: &AttachedImages) -> Vec<ImageSource> {
    let images = attached.in_text(text).into_iter();
    images
        .map(|image| ImageSource::File(image.file.to_path_buf()))
        .collect()
}

/// The local files that the Markdown of a reply names, shown or not.
pub(crate) fn markdown_files(text: &str, base: &Path) -> Vec<ImageSource> {
    if !text.contains("![") {
        return Vec::new();
    }
    Parser::new_ext(text, markdown_options())
        .filter_map(|event| match event {
            Event::Start(Tag::Image { dest_url, .. }) => local_file(&dest_url, base),
            _ => None,
        })
        .collect()
}

/// A path as people and agents write it: absolute, relative, `~/` or `file://`.
fn local_file(destination: &str, base: &Path) -> Option<ImageSource> {
    let path = if destination.starts_with("file://") {
        PathBuf::from(crate::lsp::file_path(destination).ok()?)
    } else if destination.is_empty()
        || destination.contains("://")
        || destination.to_ascii_lowercase().starts_with("data:")
    {
        return None;
    } else {
        crate::utils::expand_user_path(&crate::utils::percent_decode(destination)).ok()?
    };
    local_path(&path, base).map(ImageSource::File)
}

/// `path` as an absolute path, unless it leads to another computer. Windows
/// connects to one as soon as Red looks at such a file.
fn local_path(path: &Path, base: &Path) -> Option<PathBuf> {
    // `//server/share`, where Windows takes both slashes in any mix.
    let text = path.to_string_lossy();
    let mut start = text.chars();
    let mut slash = || matches!(start.next(), Some('/' | '\\'));
    if slash() && slash() {
        return None;
    }
    let path = base.join(path);
    // Of anything but a drive, only the one that the workspace itself is on.
    let local = other_than_drive(&path).is_none_or(|prefix| Some(prefix) == other_than_drive(base));
    (local && path.is_absolute()).then_some(path)
}

/// The share or device that a Windows path starts with.
fn other_than_drive(path: &Path) -> Option<Prefix<'_>> {
    match path.components().next() {
        Some(Component::Prefix(prefix)) => {
            Some(prefix.kind()).filter(|kind| !matches!(kind, Prefix::Disk(_)))
        }
        _ => None,
    }
}

/// What stands for a picture that has no description.
pub(crate) fn name(destination: &str) -> &str {
    destination
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or("image")
}

#[cfg(test)]
mod tests;
