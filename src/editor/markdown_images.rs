//! Inline images for standalone Markdown image lines.
//!
//! A line whose only content is `![alt](target)` becomes an image block in
//! Normal mode. Insert mode, Visual mode, and a cursor on that line show the
//! raw source, matching Markdown concealment. The block reserves vertical rows
//! from the image's aspect ratio, capped by `markdown_image_max_height`.
//!
//! Loading and drawing are shared with other surfaces: see `crate::images` and
//! [`super::image_frame`].

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::Arc,
};

use super::{
    display_layout::{image_line_segments, LineSegment},
    image_frame::{EditorImages, ImageRow, ImageSlot},
};
use crate::{
    buffer::BufferId,
    color::Color,
    images::{raster::image_cell_grid, CellPixels, ImagePresentation, ImageSource, ImageState},
    unicode_utils::{display_width, truncate_display_width},
};

const MAX_DOCUMENT_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CssUnit {
    Px,
    Percent,
}

/// A `width` or `height` attribute. Pixels are CSS pixels; percent is of the
/// window columns or of `markdown_image_max_height`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CssLength {
    value: u32,
    unit: CssUnit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ImageRef {
    pub alt: String,
    pub target: String,
    source: ImageSource,
    width: Option<CssLength>,
    height: Option<CssLength>,
}

/// Rendered image rows, plus image lines that must stay raw source.
pub(super) struct ImageLayout {
    pub rows: BTreeMap<usize, Vec<LineSegment>>,
    pub raw_lines: BTreeSet<usize>,
}

impl ImageLayout {
    pub(super) fn rendered(&self, line: usize) -> Option<&[LineSegment]> {
        self.rows.get(&line).map(Vec::as_slice)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.raw_lines.is_empty()
    }
}

struct ParsedBuffer {
    revision: u64,
    lines: Arc<BTreeMap<usize, ImageRef>>,
}

/// The image lines of the Markdown buffers that were shown.
#[derive(Default)]
pub(super) struct MarkdownImages {
    parsed: HashMap<BufferId, ParsedBuffer>,
    epoch: u64,
}

impl MarkdownImages {
    pub(super) fn epoch(&self) -> u64 {
        self.epoch
    }

    fn lines(&self, id: BufferId) -> Option<Arc<BTreeMap<usize, ImageRef>>> {
        self.parsed.get(&id).map(|parsed| Arc::clone(&parsed.lines))
    }

    fn sync(&mut self, id: BufferId, revision: u64, contents: &str, base: &Path) {
        if contents.len() > MAX_DOCUMENT_BYTES {
            if self.parsed.remove(&id).is_some() {
                self.epoch = self.epoch.wrapping_add(1);
            }
            return;
        }
        let stale = self
            .parsed
            .get(&id)
            .is_none_or(|parsed| parsed.revision != revision);
        if stale {
            let lines = Arc::new(parse_document(contents, base));
            self.parsed.insert(id, ParsedBuffer { revision, lines });
            self.epoch = self.epoch.wrapping_add(1);
        }
    }
}

impl EditorImages {
    /// Finds the images of a document and starts loading them if the terminal
    /// can show them.
    fn sync_document(
        &mut self,
        id: BufferId,
        revision: u64,
        contents: &str,
        base: &Path,
        presentation: ImagePresentation,
    ) {
        self.markdown.sync(id, revision, contents, base);
        let Some(lines) = self.markdown.lines(id) else {
            return;
        };
        for image in lines.values() {
            if presentation == ImagePresentation::Placeholder {
                self.store.track(&image.source);
            } else {
                self.store.prefetch(&image.source);
            }
        }
    }

    fn layout_for(
        &self,
        id: BufferId,
        width: usize,
        max_rows: usize,
        reveal: Option<&std::ops::Range<usize>>,
        presentation: ImagePresentation,
    ) -> ImageLayout {
        let mut rows = BTreeMap::new();
        let mut raw_lines = BTreeSet::new();
        let lines = self.markdown.lines(id).unwrap_or_default();
        for (&line, image) in lines.iter() {
            if reveal.is_some_and(|range| range.contains(&line)) {
                raw_lines.insert(line);
            }
            let size = self
                .store
                .size(&image.source)
                .filter(|_| presentation != ImagePresentation::Placeholder);
            let (cols, image_rows) = sized_cell_grid(
                size.map_or(0, |size| size.width),
                size.map_or(0, |size| size.height),
                image.width,
                image.height,
                width,
                max_rows,
                self.terminal.cell(),
            );
            let segments = if cols == 0 || image_rows == 0 {
                image_line_segments(line, 1, 1, true)
            } else {
                image_line_segments(line, image_rows, cols, size.is_none())
            };
            rows.insert(line, segments);
        }
        ImageLayout { rows, raw_lines }
    }

    /// Why an image is not there, for its placeholder.
    fn note(&self, source: &ImageSource) -> Option<String> {
        match self.store.state(source) {
            ImageState::Failed(reason) => Some(reason),
            ImageState::Loading => Some("loading".to_string()),
            ImageState::Idle | ImageState::Ready(_) => None,
        }
    }
}

pub(super) fn parse_image_line(line: &str) -> Option<ImageRef> {
    let line = line.trim();
    if line.starts_with("![") {
        return parse_markdown_image(line);
    }
    parse_html_image_line(line)
}

fn parse_markdown_image(line: &str) -> Option<ImageRef> {
    let rest = line.strip_prefix("![")?;
    let (alt, rest) = split_bracket(rest)?;
    let rest = rest.strip_prefix("](")?;
    let (target, rest) = parse_destination(rest)?;
    if target.is_empty() || !rest.trim().is_empty() {
        return None;
    }
    let source = classify_target(&target)?;
    Some(ImageRef {
        alt,
        target,
        source,
        width: None,
        height: None,
    })
}

/// A line whose only content is `<img>`, optionally wrapped in one `<p>`.
fn parse_html_image_line(line: &str) -> Option<ImageRef> {
    let inner = unwrap_paragraph(line)?.trim();
    let (attrs, rest) = parse_img_tag(inner)?;
    if !rest.trim().is_empty() {
        return None;
    }
    let target = attrs.src?;
    if target.is_empty() {
        return None;
    }
    let source = classify_target(&target)?;
    Some(ImageRef {
        alt: attrs.alt,
        target,
        source,
        width: attrs.width.as_deref().and_then(parse_css_length),
        height: attrs.height.as_deref().and_then(parse_css_length),
    })
}

fn unwrap_paragraph(line: &str) -> Option<&str> {
    let bytes = line.as_bytes();
    let is_p = bytes.len() > 2
        && bytes[0] == b'<'
        && bytes[1].eq_ignore_ascii_case(&b'p')
        && !bytes
            .get(2)
            .is_some_and(|byte| byte.is_ascii_alphanumeric());
    if !is_p {
        return Some(line);
    }
    if !line.to_ascii_lowercase().ends_with("</p>") {
        return None;
    }
    let gt = tag_gt(line, 2)?;
    let close = line.to_ascii_lowercase().rfind("</p>")?;
    if close <= gt {
        return None;
    }
    Some(line[gt + 1..close].trim())
}

fn tag_gt(text: &str, from: usize) -> Option<usize> {
    let mut quote = None;
    for (offset, character) in text.get(from..)?.char_indices() {
        match (quote, character) {
            (None, '"' | '\'') => quote = Some(character),
            (Some(open), character) if character == open => quote = None,
            (None, '>') => return Some(from + offset),
            _ => {}
        }
    }
    None
}

struct ImgAttrs {
    src: Option<String>,
    alt: String,
    width: Option<String>,
    height: Option<String>,
}

fn parse_img_tag(input: &str) -> Option<(ImgAttrs, &str)> {
    let input = input.trim();
    let rest = input.strip_prefix('<')?;
    let name_end = rest.find(|character: char| !character.is_ascii_alphanumeric())?;
    if !rest[..name_end].eq_ignore_ascii_case("img") {
        return None;
    }
    let mut index = name_end;
    let mut attrs = ImgAttrs {
        src: None,
        alt: String::new(),
        width: None,
        height: None,
    };
    let bytes = rest.as_bytes();
    loop {
        while index < rest.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if rest[index..].starts_with("/>") {
            return Some((attrs, &rest[index + 2..]));
        }
        if rest[index..].starts_with('>') {
            return Some((attrs, &rest[index + 1..]));
        }
        if index >= rest.len() {
            return None;
        }
        let name_start = index;
        while index < rest.len()
            && (bytes[index].is_ascii_alphanumeric()
                || bytes[index] == b'-'
                || bytes[index] == b':')
        {
            index += 1;
        }
        if index == name_start {
            return None;
        }
        let name = rest[name_start..index].to_ascii_lowercase();
        while index < rest.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index >= rest.len() || bytes[index] != b'=' {
            continue;
        }
        index += 1;
        while index < rest.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        let (value, next) = parse_attr_value(rest, index)?;
        // Decode after finding the attribute boundary. An encoded quote
        // belongs to the value and must not terminate the attribute.
        let decoded = || html_escape::decode_html_entities(value).into_owned();
        match name.as_str() {
            "src" => attrs.src = Some(decoded()),
            "alt" => attrs.alt = decoded(),
            "width" => attrs.width = Some(decoded()),
            "height" => attrs.height = Some(decoded()),
            _ => {}
        }
        index = next;
    }
}

fn parse_attr_value(input: &str, index: usize) -> Option<(&str, usize)> {
    let rest = input.get(index..)?;
    let Some(quote) = rest
        .chars()
        .next()
        .filter(|character| *character == '"' || *character == '\'')
    else {
        // Slashes belong in unquoted paths. A slash immediately before `>` is
        // the tag's own closer (`<img src=a.png/>`).
        let end = rest
            .find(|character: char| character.is_ascii_whitespace() || character == '>')
            .unwrap_or(rest.len());
        if end == 0 {
            return None;
        }
        let mut value = &rest[..end];
        let mut next = index + end;
        if value.ends_with('/') && rest[end..].starts_with('>') {
            value = &value[..value.len() - 1];
            next -= 1;
        }
        if value.is_empty() {
            return None;
        }
        return Some((value, next));
    };
    let body = &rest[quote.len_utf8()..];
    let end = body.find(quote)?;
    Some((
        &body[..end],
        index + quote.len_utf8() + end + quote.len_utf8(),
    ))
}

fn parse_css_length(raw: &str) -> Option<CssLength> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if let Some(number) = raw.strip_suffix('%') {
        let value = parse_u32(number.trim())?;
        return (value > 0).then_some(CssLength {
            value,
            unit: CssUnit::Percent,
        });
    }
    let number = raw
        .split_at_checked(raw.len().saturating_sub(2))
        .filter(|(_, suffix)| suffix.eq_ignore_ascii_case("px"))
        .map_or(raw, |(number, _)| number);
    let value = parse_u32(number.trim())?;
    (value > 0).then_some(CssLength {
        value,
        unit: CssUnit::Px,
    })
}

fn parse_u32(raw: &str) -> Option<u32> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok()
}

fn split_bracket(input: &str) -> Option<(String, &str)> {
    let end = input.find(']')?;
    Some((input[..end].to_string(), &input[end..]))
}

fn parse_destination(input: &str) -> Option<(String, &str)> {
    let input = input.trim_start();
    let (target, rest) = if let Some(rest) = input.strip_prefix('<') {
        let end = rest.find('>')?;
        (crate::utils::percent_decode(&rest[..end]), &rest[end + 1..])
    } else {
        let end = input.find([' ', '\t', ')'])?;
        (input[..end].to_string(), &input[end..])
    };
    let rest = rest.trim_start();
    let rest = if let Some(quoted) = rest.strip_prefix('"').or_else(|| rest.strip_prefix('\'')) {
        let quote = rest.as_bytes()[0] as char;
        let end = quoted.find(quote)?;
        quoted[end + 1..].trim_start()
    } else {
        rest
    };
    let rest = rest.strip_prefix(')')?;
    Some((target, rest))
}

fn classify_target(target: &str) -> Option<ImageSource> {
    let lower = target.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        Some(ImageSource::Url(target.to_string()))
    } else if let Some(path) = target.strip_prefix("file://") {
        Some(ImageSource::File(PathBuf::from(
            crate::utils::percent_decode(path),
        )))
    } else if lower.starts_with("data:") {
        None
    } else {
        Some(ImageSource::File(PathBuf::from(target)))
    }
}

fn parse_document(contents: &str, base: &Path) -> BTreeMap<usize, ImageRef> {
    use pulldown_cmark::{Event, Parser, Tag};

    let mut images = BTreeMap::new();
    if !contents.contains("![") && !contents.contains('<') {
        return images;
    }

    // Only index standalone declarations in live Markdown. In particular,
    // never schedule image loads for code, comments or raw HTML examples.
    let mut lines = contents.split_inclusive('\n').enumerate();
    let mut offset = 0;
    for (event, range) in Parser::new(contents).into_offset_iter() {
        let block = match event {
            Event::Start(Tag::HtmlBlock) => true,
            Event::Start(Tag::Image { .. }) | Event::InlineHtml(_) => false,
            _ => continue,
        };
        while offset < range.end {
            let Some((index, line)) = lines.next() else {
                break;
            };
            let start = offset;
            offset += line.len();
            if offset <= range.start {
                continue;
            }
            // CommonMark can group consecutive standalone HTML images in
            // one block. Stop at any other line, including a comment opener.
            if block && !line.trim_start().starts_with('<') {
                break;
            }
            if !block && (range.start < start || range.end > offset) {
                break;
            }
            let Some(mut image) = parse_image_line(line) else {
                break;
            };
            if let ImageSource::File(path) = &image.source {
                // Any other than a local file stays as it is written.
                let Some(path) = crate::local_paths::local_path(path, base) else {
                    continue;
                };
                image.source = ImageSource::File(path);
            }
            images.insert(index, image);
        }
    }
    images
}

/// Columns and rows for an image, with an optional HTML `width` / `height`.
///
/// CSS pixels divide by the cell size (`10×20` until the terminal reports
/// one). A percent is a share of the window columns or of `max_rows`. When
/// one side is missing, the decoded picture's aspect fills it in. Either
/// viewport limit scales the entire box proportionally.
fn sized_cell_grid(
    natural_w: u32,
    natural_h: u32,
    html_w: Option<CssLength>,
    html_h: Option<CssLength>,
    max_cols: usize,
    max_rows: usize,
    cell: CellPixels,
) -> (u16, u16) {
    if html_w.is_none() && html_h.is_none() {
        return image_cell_grid(natural_w, natural_h, max_cols, max_rows, cell);
    }
    if max_cols == 0 || max_rows == 0 {
        return (0, 0);
    }
    // Products include user-supplied percentages and decoded pixel sizes.
    let max_cols = max_cols.min(usize::from(u16::MAX)) as u128;
    let max_rows = max_rows.min(64) as u128;
    let cell_w = u128::from(cell.width.max(1));
    let cell_h = u128::from(cell.height.max(1));
    let along = |length: CssLength, span: u128, cell_px: u128| {
        let value = u128::from(length.value);
        match length.unit {
            CssUnit::Px => value / cell_px,
            CssUnit::Percent => value * span / 100,
        }
        .max(1)
    };
    let width = html_w.map(|w| along(w, max_cols, cell_w));
    let height = html_h.map(|h| along(h, max_rows, cell_h));
    let aspect_w = u128::from(natural_w) * cell_h;
    let aspect_h = u128::from(natural_h) * cell_w;
    let (mut cols, mut rows) = match (width, height) {
        (Some(w), None) if aspect_w > 0 => {
            let cols = w.min(max_cols);
            (cols, (cols * aspect_h / aspect_w).max(1))
        }
        (None, Some(h)) if aspect_h > 0 => {
            let rows = h.min(max_rows);
            ((rows * aspect_w / aspect_h).max(1), rows)
        }
        _ => (width.unwrap_or(1), height.unwrap_or(1)),
    };
    // Fit both dimensions at once using whichever limit is tighter.
    if cols > max_cols && rows * max_cols <= cols * max_rows {
        rows = (rows * max_cols / cols).max(1);
        cols = max_cols;
    } else if rows > max_rows {
        cols = (cols * max_rows / rows).max(1);
        rows = max_rows;
    }
    (cols as u16, rows as u16)
}

pub(super) fn placeholder_text(
    alt: &str,
    target: &str,
    note: Option<&str>,
    width: usize,
) -> String {
    let text = if let Some(note) = note.filter(|note| !note.is_empty()) {
        format!("[image: {alt} ({target}) - {note}]")
    } else {
        format!("[image: {alt} ({target})]")
    };
    if width == 0 {
        return String::new();
    }
    if display_width(&text) <= width {
        text
    } else if width == 1 {
        truncate_display_width(&text, width)
    } else {
        format!("{}…", truncate_display_width(&text, width - 1))
    }
}

impl super::Editor {
    pub(super) fn markdown_image_max_rows(&self) -> usize {
        let configured = self.config.markdown_image_max_height;
        if configured == 0 {
            16
        } else {
            configured.min(64)
        }
    }

    pub(super) fn markdown_images_enabled(&self, window: &crate::window::Window) -> bool {
        self.highlight_language_id_for_buffer_index(window.buffer_index)
            .as_deref()
            == Some("markdown")
    }

    pub(super) fn markdown_image_source_reveal(
        &self,
        window: &crate::window::Window,
    ) -> Option<std::ops::Range<usize>> {
        if !window.active || !self.markdown_images_enabled(window) {
            return None;
        }
        let line = window.vtop + window.cy;
        if self.has_multi_cursor_session() {
            return Some(0..self.current_buffer().len().saturating_add(1));
        }
        if self.is_visual() {
            let anchor = self.selection_start.map_or(line, |point| point.y);
            return Some(anchor.min(line)..anchor.max(line) + 1);
        }
        Some(line..line + 1)
    }

    pub(super) fn prepare_markdown_images(
        &self,
        window: &crate::window::Window,
    ) -> Option<ImageLayout> {
        if !self.markdown_images_enabled(window) {
            return None;
        }
        let buffer = self.buffer_manager.get(window.buffer_index)?;
        let base = buffer
            .file
            .as_deref()
            .and_then(|file| Path::new(file).parent())
            .map(Path::to_path_buf)
            .unwrap_or_else(crate::utils::get_workspace_path);
        let mut images = self.images.borrow_mut();
        let presentation = images.terminal.presentation(self.config.markdown_images);
        images.sync_document(
            buffer.id(),
            buffer.revision(),
            &buffer.contents(),
            &base,
            presentation,
        );
        let reveal = self.markdown_image_source_reveal(window);
        let layout = images.layout_for(
            buffer.id(),
            self.window_content_width(window),
            self.markdown_image_max_rows(),
            reveal.as_ref(),
            presentation,
        );
        (!layout.is_empty()).then_some(layout)
    }

    pub(super) fn active_has_markdown_images(&self) -> bool {
        self.window_manager
            .active_window()
            .and_then(|window| self.prepare_markdown_images(window))
            .is_some_and(|layout| layout.rows.values().any(|rows| rows.len() > 1))
    }

    pub(super) fn markdown_image_line_segments(
        &self,
        line: usize,
        _width: usize,
    ) -> Option<Vec<LineSegment>> {
        let window = self.window_manager.active_window()?;
        let layout = self.prepare_markdown_images(window)?;
        layout.rendered(line).map(ToOwned::to_owned)
    }

    pub(super) fn image_line_is_raw(&self, line: usize) -> bool {
        let Some(window) = self.window_manager.active_window() else {
            return false;
        };
        self.prepare_markdown_images(window)
            .is_some_and(|layout| layout.raw_lines.contains(&line))
    }

    pub(super) fn paint_markdown_image_segment(
        &self,
        buffer: &mut crate::editor::RenderBuffer,
        window: &crate::window::Window,
        segment: &LineSegment,
        origin_x: usize,
        origin_y: usize,
        content_width: usize,
    ) -> bool {
        let Some(span) = segment.image else {
            return false;
        };
        let editor_style = self.theme.style.clone();
        buffer.fill_rect(
            origin_x,
            origin_y,
            content_width,
            1,
            ' ',
            &editor_style,
            &self.theme,
        );
        let images = &mut *self.images.borrow_mut();
        let buffer_id = self.buffer_manager[window.buffer_index].id();
        let Some(lines) = images.markdown.lines(buffer_id) else {
            return true;
        };
        let Some(image) = lines.get(&segment.line) else {
            return true;
        };
        let presentation = images.terminal.presentation(self.config.markdown_images);
        if !span.placeholder && presentation != ImagePresentation::Placeholder {
            images.paint_row(
                buffer,
                &image.source,
                ImageRow {
                    slot: ImageSlot::in_window(window.id, buffer_id, segment.line),
                    x: origin_x,
                    y: origin_y,
                    cols: span.cols,
                    rows: span.rows,
                    index: span.index,
                },
                content_width,
                presentation,
            );
        } else if span.index == 0 {
            let text = placeholder_text(
                &image.alt,
                &image.target,
                images.note(&image.source).as_deref(),
                content_width,
            );
            let style = self
                .theme
                .get_style("markup.underline.link.markdown")
                .unwrap_or_else(|| crate::theme::Style {
                    fg: Some(Color::Rgb {
                        r: 120,
                        g: 170,
                        b: 220,
                    }),
                    italic: true,
                    ..crate::theme::Style::default()
                });
            buffer.set_text(origin_x, origin_y, &text, &style);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use image::ImageEncoder as _;

    use super::*;
    use crate::{config::MarkdownImagesMode, editor::image_frame::image_hidden_by_overlays};

    #[test]
    fn parses_local_absolute_and_remote_image_lines() {
        let relative = parse_image_line("![alt](./pic.png)").unwrap();
        assert_eq!(relative.alt, "alt");
        assert!(
            matches!(relative.source, ImageSource::File(ref path) if path.ends_with("pic.png"))
        );

        let absolute = parse_image_line("![shot](/tmp/shot.png)").unwrap();
        assert!(
            matches!(absolute.source, ImageSource::File(ref path) if path == Path::new("/tmp/shot.png"))
        );

        let remote = parse_image_line("  ![hello](https://example.com/a.png \"title\")  ").unwrap();
        assert_eq!(remote.alt, "hello");
        assert!(matches!(remote.source, ImageSource::Url(ref url) if url.starts_with("https://")));

        let insecure = parse_image_line("![](http://example.com/a.jpg)").unwrap();
        assert!(matches!(insecure.source, ImageSource::Url(_)));

        let spaced = parse_image_line("![a](<my file.png>)").unwrap();
        assert_eq!(spaced.target, "my file.png");

        assert!(parse_image_line("not an image").is_none());
        assert!(parse_image_line("![alt](pic.png) trailing").is_none());
        assert!(parse_image_line("![alt][ref]").is_none());
        assert!(parse_image_line("```").is_none());
    }

    #[test]
    fn a_document_shows_local_pictures() {
        let base = Path::new("docs");
        for line in [
            r"![x](//host.example/share/a.png)",
            r"![x](\\host.example\share\a.png)",
            r"![x](/\host.example/share/a.png)",
            r"![x](\/host.example/share/a.png)",
            r"![x](</%5Chost.example/share/a.png>)",
            r"![x](\\?\UNC\host.example\share\a.png)",
            r"![x](\??\UNC\host.example\share\a.png)",
            r"![x](file:////host.example/share/a.png)",
            r"![x](file:///%5Chost.example/share/a.png)",
            r#"<img src="//host.example/share/a.png">"#,
            r"<img src=\\host.example\share\a.png>",
            r#"<p><img src="/\host.example/share/a.png"></p>"#,
        ] {
            assert!(parse_document(line, base).is_empty(), "{line}");
        }
        let own = parse_document("![x](a.png)\n\n![x](../b.png)", base);
        let own: Vec<_> = own.into_values().map(|image| image.source).collect();
        assert_eq!(
            own,
            ["docs/a.png", "docs/../b.png"].map(|file| ImageSource::File(file.into()))
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_document_on_a_share_shows_the_pictures_of_that_share() {
        let base = Path::new(r"\\host.example\share\docs");
        let document = "![x](a.png)\n\n![x](//HOST.example/share/b.png)\n\n\
                        ![x](//host.example/other/c.png)\n\n![x](//other.example/share/d.png)";
        let own = parse_document(document, base);
        let own: Vec<_> = own.into_values().map(|image| image.source).collect();
        assert_eq!(
            own,
            [base.join("a.png"), "//HOST.example/share/b.png".into()].map(ImageSource::File)
        );
    }

    #[test]
    fn html_img_lines_read_quoted_and_unquoted_attributes() {
        let quoted = parse_image_line(
            r#"<img src="https://example.com/a.png" alt="Hello" width="200" height="40%">"#,
        )
        .unwrap();
        assert_eq!(quoted.alt, "Hello");
        assert!(matches!(quoted.source, ImageSource::Url(_)));
        assert_eq!(
            quoted.width,
            Some(CssLength {
                value: 200,
                unit: CssUnit::Px
            })
        );
        assert_eq!(
            quoted.height,
            Some(CssLength {
                value: 40,
                unit: CssUnit::Percent
            })
        );

        let bare = parse_image_line("<img src=./pic.png alt=shot width=50% />").unwrap();
        assert_eq!(bare.alt, "shot");
        assert_eq!(bare.target, "./pic.png");
        assert!(matches!(bare.source, ImageSource::File(_)));
        assert_eq!(
            bare.width,
            Some(CssLength {
                value: 50,
                unit: CssUnit::Percent
            })
        );

        let wrapped = parse_image_line(
            r#"<p align="center"><img src='./shot.png' alt="x" width="200px"></p>"#,
        )
        .unwrap();
        assert_eq!(wrapped.alt, "x");
        assert_eq!(wrapped.target, "./shot.png");
        assert_eq!(
            wrapped.width,
            Some(CssLength {
                value: 200,
                unit: CssUnit::Px
            })
        );

        let invalid = parse_image_line(r#"<img src="a.png" width="€" height="1😀">"#).unwrap();
        assert_eq!((invalid.width, invalid.height), (None, None));
        assert_eq!(parse_css_length("16pX").unwrap().value, 16);

        let upper =
            parse_image_line(r#"<P ALIGN="center"><IMG SRC="./A.PNG" ALT="Hi"></P>"#).unwrap();
        assert_eq!(upper.alt, "Hi");
        assert_eq!(upper.target, "./A.PNG");

        assert!(parse_image_line(r#"<img src="data:image/png;base64,aaaa">"#).is_none());
        assert!(parse_image_line(r#"<img src="">"#).is_none());
        assert!(parse_image_line(r#"<img alt="only">"#).is_none());
        assert!(parse_image_line(r#"see <img src="a.png">"#).is_none());
        assert!(parse_image_line(r#"<div><img src="a.png"></div>"#).is_none());
        assert!(parse_image_line(r#"<img src="a.png"> trailing"#).is_none());
        assert!(parse_image_line(r#"<p><img src="a.png"></p> extra"#).is_none());

        let source = "```\n<img src=\"./pic.png\">\n```\n<img src=\"./real.png\" alt=\"real\">\n";
        let images = parse_document(source, Path::new("/notes"));
        assert_eq!(images.len(), 1);
        assert_eq!(images[&3].alt, "real");
        match &images[&3].source {
            ImageSource::File(path) => {
                assert!(path.starts_with("/notes"), "{path:?}");
                assert!(path.ends_with("real.png"), "{path:?}");
            }
            _ => panic!("local src"),
        }
    }

    #[test]
    fn oversized_html_images_fit_both_axes_proportionally() {
        let cell = CellPixels::default();
        let width = parse_css_length("1000px");
        let height = parse_css_length("200px");
        for (w, h) in [(width, None), (None, height), (width, height)] {
            assert_eq!(sized_cell_grid(1000, 200, w, h, 50, 16, cell), (50, 5));
            assert_eq!(sized_cell_grid(1000, 200, w, h, 50, 4, cell), (40, 4));
        }
        let huge = parse_css_length("4294967295%");
        assert_eq!(
            sized_cell_grid(1, u32::MAX, huge, None, 1000, 16, cell),
            (1, 16)
        );
    }

    #[test]
    fn html_width_maps_pixels_and_percent_and_caps_rows() {
        let cell = CellPixels::default();
        let width = Some(CssLength {
            value: 200,
            unit: CssUnit::Px,
        });
        assert_eq!(
            sized_cell_grid(200, 100, width, None, 80, 16, cell),
            (20, 5)
        );

        let percent = Some(CssLength {
            value: 50,
            unit: CssUnit::Percent,
        });
        assert_eq!(
            sized_cell_grid(200, 100, percent, None, 80, 16, cell),
            (40, 10)
        );

        let tall = Some(CssLength {
            value: 800,
            unit: CssUnit::Px,
        });
        let high = Some(CssLength {
            value: 800,
            unit: CssUnit::Px,
        });
        assert_eq!(sized_cell_grid(0, 0, tall, high, 80, 16, cell), (32, 16));

        assert_eq!(
            sized_cell_grid(200, 100, None, None, 80, 16, cell),
            image_cell_grid(200, 100, 80, 16, cell)
        );
    }

    #[test]
    fn html_img_reveal_marks_the_source_line() {
        let mut runtime = EditorImages::new();
        let id = BufferId::from_test_id(11);
        let source = "<img src=\"./missing.png\" alt=\"pic\" width=\"200\">\nnext\n";
        runtime.sync_document(
            id,
            1,
            source,
            Path::new("/tmp"),
            ImagePresentation::Halfblocks,
        );
        let hidden = runtime.layout_for(id, 80, 16, None, ImagePresentation::Halfblocks);
        let span = hidden.rendered(0).unwrap()[0].image.unwrap();
        assert!(span.placeholder);
        assert_eq!((span.cols, span.rows), (20, 1));
        assert!(!hidden.raw_lines.contains(&0));

        let revealed = runtime.layout_for(id, 80, 16, Some(&(0..1)), ImagePresentation::Halfblocks);
        assert!(revealed.raw_lines.contains(&0));
        assert!(!revealed.raw_lines.contains(&1));
    }

    #[test]
    fn html_images_decode_references_once_before_resolving_the_source() {
        let local = parse_image_line(
            r#"<img src="a&amp;b.png" alt="&quot;A&#x26;B&quot; &amp;amp;" width="&#53;0%">"#,
        )
        .unwrap();
        assert_eq!(local.source, ImageSource::File("a&b.png".into()));
        assert_eq!(local.alt, "\"A&B\" &amp;");
        assert_eq!(local.width, parse_css_length("50%"));
        let remote = parse_image_line(r#"<img src="https://example.org/x?a=1&amp;b=2">"#).unwrap();
        assert_eq!(
            remote.source,
            ImageSource::Url("https://example.org/x?a=1&b=2".into())
        );
        assert_eq!(
            parse_image_line("<img src=&#x03B1;.png>").unwrap().target,
            "α.png"
        );
        assert!(parse_image_line("<img src=data&#58;image/png>").is_none());
    }

    #[test]
    fn images_are_indexed_only_in_live_markdown() {
        let source = [
            "<!--",
            "<img src=https://example.invalid/hidden.png>",
            "-->",
            "    <img src=indented.png>",
            "",
            "text `code",
            "<img src=span.png>",
            "end`",
            "",
            "````text",
            "```",
            "<img src=fenced.png>",
            "```",
            "````",
            "<pre>",
            "<img src=raw.png>",
            "</pre>",
            "",
            "<img src=one.png>",
            "<p><img src=two.png></p>",
            "",
            "![three](three.png)",
        ]
        .join("\r\n");
        let images = parse_document(&source, Path::new("/notes"));
        assert_eq!(images.keys().copied().collect::<Vec<_>>(), [18, 19, 21]);
    }

    #[test]
    fn fenced_images_are_not_document_images() {
        let source = "```\n![alt](pic.png)\n```\n![real](./pic.png)\n";
        let images = parse_document(source, Path::new("/notes"));
        assert_eq!(images.len(), 1);
        assert!(images.contains_key(&3));
        assert_eq!(images[&3].alt, "real");
    }

    #[test]
    fn virtual_rows_collapse_when_the_line_is_revealed() {
        let mut runtime = EditorImages::new();
        let id = BufferId::from_test_id(7);
        let source = "![alt](./missing.png)\nnext\n";
        runtime.sync_document(
            id,
            1,
            source,
            Path::new("/tmp"),
            ImagePresentation::Halfblocks,
        );
        let hidden = runtime.layout_for(id, 40, 8, None, ImagePresentation::Halfblocks);
        assert!(!hidden.rendered(0).unwrap().is_empty());
        assert!(hidden
            .rendered(0)
            .unwrap()
            .iter()
            .all(|row| row.image.is_some()));
        assert!(!hidden.raw_lines.contains(&0));

        let revealed = runtime.layout_for(id, 40, 8, Some(&(0..1)), ImagePresentation::Halfblocks);
        assert!(revealed.rendered(0).is_some());
        assert!(revealed.raw_lines.contains(&0));
        let hidden_rows = hidden.rendered(0).unwrap().len();
        let revealed_rows = revealed.rendered(0).unwrap().len();
        assert_eq!(hidden_rows, revealed_rows);
    }

    #[test]
    fn layout_reserves_vertical_space_for_an_image_line() {
        // The grid helper is what layout uses once pixels are known.
        let (cols, rows) = image_cell_grid(200, 100, 80, 10, CellPixels::default());
        let segments = image_line_segments(2, rows, cols, false);
        assert_eq!(segments.len(), usize::from(rows));
        assert_eq!(segments[0].line, 2);
        assert_eq!(segments[0].start_col, 0);
        assert_eq!(segments.last().unwrap().start_col, usize::from(rows) - 1);
        assert!(segments[0].first_segment);
        assert!(segments.last().unwrap().last_segment);
        let visible: Vec<_> = segments
            .iter()
            .filter(|segment| segment.start_col >= 2)
            .collect();
        assert_eq!(visible.len(), usize::from(rows) - 2);
        assert_eq!(visible[0].start_col, 2);
    }

    #[test]
    fn placeholder_names_the_image_and_the_error() {
        assert_eq!(
            placeholder_text("alt", "pic.png", None, 80),
            "[image: alt (pic.png)]"
        );
        assert_eq!(
            placeholder_text("alt", "pic.png", Some("not found"), 80),
            "[image: alt (pic.png) - not found]"
        );
        let clipped = placeholder_text("alt", "pic.png", None, 8);
        assert!(display_width(&clipped) <= 8);
    }

    #[test]
    fn display_layout_reserves_image_rows_and_scrolls_inside_them() {
        use super::super::display_layout::{
            layout_lines_with_tables, BreakIndentOptions, LayoutConfig,
        };

        let plan = ImageLayout {
            rows: BTreeMap::from([(0, image_line_segments(0, 4, 10, false))]),
            raw_lines: BTreeSet::new(),
        };
        let lines = vec!["![alt](pic.png)\n".to_string(), "after\n".to_string()];
        let config = LayoutConfig {
            content_width: 20,
            height: 10,
            wrap: true,
            vtop: 0,
            vleft: 0,
            skipcol: 0,
            break_indent: BreakIndentOptions::disabled(),
        };
        let layout = layout_lines_with_tables(
            &lines,
            2,
            config.clone(),
            None,
            None,
            None,
            None,
            Some(&plan),
            None,
        );
        assert_eq!(layout.rows.len(), 5);
        assert!(layout.rows[..4]
            .iter()
            .all(|row| row.line == 0 && row.image.is_some()));
        assert_eq!(layout.rows[4].line, 1);
        assert_eq!(layout.rows[4].row, 4);

        let scrolled = layout_lines_with_tables(
            &lines,
            2,
            LayoutConfig {
                skipcol: 2,
                ..config
            },
            None,
            None,
            None,
            None,
            Some(&plan),
            None,
        );
        let image_rows: Vec<_> = scrolled.rows.iter().filter(|row| row.line == 0).collect();
        assert_eq!(image_rows.len(), 2);
        assert_eq!(image_rows[0].start_col, 2);
        assert_eq!(scrolled.rows.last().unwrap().line, 1);
    }

    #[test]
    fn normal_mode_draws_a_placeholder_until_the_cursor_lands_on_the_image() {
        use crate::{
            buffer::Buffer,
            config::Config,
            editor::render_buffer::RenderBuffer,
            theme::{Style, Theme},
        };

        let mut config: Config = toml::from_str(include_str!("../../default_config.toml")).unwrap();
        config.lsp.servers.clear();
        config.clipboard.enabled = false;
        config.scrolloff = Some(0);
        config.markdown_images = MarkdownImagesMode::Off;
        let lsp = Box::new(crate::lsp::LspManager::new(config.lsp.clone()));
        let mut editor = crate::editor::Editor::with_size(
            lsp,
            80,
            12,
            config,
            Theme::default(),
            vec![Buffer::new(
                Some("/tmp/notes.md".into()),
                "hello\n![alt](missing.png)\n".into(),
            )],
        )
        .unwrap();
        editor.test_disable_terminal_output();

        let mut frame = RenderBuffer::new(80, 12, &Style::default());
        editor.render(&mut frame).unwrap();
        let screen = frame_text(&frame);
        assert!(screen.contains("hello"), "{screen}");
        assert!(
            screen.contains("[image: alt (missing.png) - not found]"),
            "{screen}"
        );
        assert!(!screen.contains("![alt]"), "{screen}");

        editor.window_mut().cy = 1;
        editor.render(&mut frame).unwrap();
        let screen = frame_text(&frame);
        assert!(screen.contains("![alt](missing.png)"), "{screen}");
        assert!(!screen.contains("[image:"), "{screen}");
    }

    #[tokio::test]
    async fn images_that_are_off_are_not_downloaded() {
        use crate::{
            buffer::Buffer,
            config::Config,
            editor::render_buffer::RenderBuffer,
            theme::{Style, Theme},
        };

        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/a.png", server.local_addr().unwrap());
        for (mode, downloads) in [
            (MarkdownImagesMode::Off, false),
            (MarkdownImagesMode::Halfblocks, true),
        ] {
            let mut config: Config =
                toml::from_str(include_str!("../../default_config.toml")).unwrap();
            config.lsp.servers.clear();
            config.clipboard.enabled = false;
            config.markdown_images = mode;
            let mut editor = crate::editor::Editor::with_size(
                Box::new(crate::lsp::LspManager::new(config.lsp.clone())),
                80,
                12,
                config,
                Theme::default(),
                vec![Buffer::new(
                    Some("/tmp/notes.md".into()),
                    format!("hello\n![alt]({url})\n"),
                )],
            )
            .unwrap();
            editor.test_disable_terminal_output();
            let source = ImageSource::Url(url.clone());

            let mut frame = RenderBuffer::new(80, 12, &Style::default());
            editor.render(&mut frame).unwrap();
            let screen = frame_text(&frame);
            assert_eq!(
                matches!(
                    editor.images.borrow().store.state(&source),
                    ImageState::Loading
                ),
                downloads,
                "{mode:?}: {screen}"
            );
            assert_eq!(
                screen.contains(&format!("[image: alt ({url})]")),
                !downloads,
                "{screen}"
            );
        }
    }

    #[test]
    fn halfblocks_paint_away_from_the_cursor_and_source_returns_on_the_line() {
        use crate::{
            buffer::Buffer,
            config::Config,
            editor::render_buffer::RenderBuffer,
            theme::{Style, Theme},
        };

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("swatch.png");
        let mut rgba = vec![0u8; 8 * 8 * 4];
        for y in 0..8 {
            for x in 0..8 {
                let index = (y * 8 + x) * 4;
                rgba[index + usize::from((x + y) % 2 == 1) * 2] = 255;
                rgba[index + 3] = 255;
            }
        }
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&rgba, 8, 8, image::ExtendedColorType::Rgba8)
            .unwrap();
        std::fs::write(&path, &png).unwrap();

        let mut config: Config = toml::from_str(include_str!("../../default_config.toml")).unwrap();
        config.lsp.servers.clear();
        config.clipboard.enabled = false;
        config.scrolloff = Some(0);
        config.markdown_images = MarkdownImagesMode::Halfblocks;
        // A relative name stays one row on every OS. An absolute macOS temp
        // path is long enough to wrap the declaration and shift the next line.
        let source = "hello\n![swatch](swatch.png)\nafter\n".to_string();
        let lsp = Box::new(crate::lsp::LspManager::new(config.lsp.clone()));
        let mut editor = crate::editor::Editor::with_size(
            lsp,
            80,
            16,
            config,
            Theme::default(),
            vec![Buffer::new(
                Some(dir.path().join("notes.md").display().to_string()),
                source,
            )],
        )
        .unwrap();
        editor.test_disable_terminal_output();
        let mut frame = RenderBuffer::new(80, 16, &Style::default());
        render_loaded(&mut editor, &mut frame);
        let screen = frame_text(&frame);
        let swatch = frame
            .cells
            .iter()
            .find(|cell| {
                matches!(
                    cell.style.fg.or(cell.style.bg),
                    Some(crate::color::Color::Rgb { r, g, b }) if r > 150 && g < 80 && b < 80
                )
            })
            .unwrap();
        assert!(
            is_block_glyph(&swatch.text) || swatch.text == " ",
            "image cell {:?} screen {screen}",
            swatch.text
        );
        assert!(
            screen
                .chars()
                .any(|glyph| is_block_glyph(&glyph.to_string())),
            "{screen}"
        );
        assert!(!screen.contains("![swatch]"), "{screen}");

        let after_row = frame_row(&frame, "after");
        editor.window_mut().cy = 1;
        editor.render(&mut frame).unwrap();
        let screen = frame_text(&frame);
        assert!(screen.contains("![swatch]"), "{screen}");
        assert_eq!(
            frame_row(&frame, "after"),
            after_row,
            "the declaration stays inside the image block: {screen}"
        );
        assert!(
            screen
                .chars()
                .any(|glyph| is_block_glyph(&glyph.to_string())),
            "the image stays under the declaration line: {screen}"
        );
    }

    #[tokio::test]
    async fn vertical_motion_steps_over_image_rows() {
        use crate::{buffer::Buffer, config::Config, editor::Action, theme::Theme};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("swatch.png");
        let mut rgba = vec![0u8; 8 * 8 * 4];
        for y in 0..8 {
            for x in 0..8 {
                let index = (y * 8 + x) * 4;
                rgba[index + usize::from((x + y) % 2 == 1) * 2] = 255;
                rgba[index + 3] = 255;
            }
        }
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&rgba, 8, 8, image::ExtendedColorType::Rgba8)
            .unwrap();
        std::fs::write(&path, &png).unwrap();

        let mut config: Config = toml::from_str(include_str!("../../default_config.toml")).unwrap();
        config.lsp.servers.clear();
        config.clipboard.enabled = false;
        config.scrolloff = Some(0);
        config.wrap = Some(true);
        config.markdown_images = MarkdownImagesMode::Halfblocks;
        let source = "before\n![swatch](swatch.png)\nafter\n".to_string();
        let lsp = Box::new(crate::lsp::LspManager::new(config.lsp.clone()));
        let mut editor = crate::editor::Editor::with_size(
            lsp,
            40,
            24,
            config,
            Theme::default(),
            vec![Buffer::new(
                Some(dir.path().join("notes.md").display().to_string()),
                source,
            )],
        )
        .unwrap();
        editor.test_disable_terminal_output();
        let focused = editor.window_mut();
        focused.cy = 1;
        focused.cx = 0;
        editor.refresh_cursor_goal();

        editor
            .test_execute_production_action(Action::MoveDown)
            .await
            .unwrap();
        assert_eq!(
            editor.test_buffer_line(),
            2,
            "j from column 0 leaves the image line, cx {}",
            editor.test_cursor_x()
        );

        let focused = editor.window_mut();
        focused.cy = 1;
        focused.cx = 0;
        focused.vtop = 0;
        focused.skipcol = 0;
        editor.refresh_cursor_goal();
        editor
            .test_execute_production_action(Action::MoveToLineEnd)
            .await
            .unwrap();
        assert_eq!(editor.test_buffer_line(), 1);
        editor
            .test_execute_production_action(Action::MoveDown)
            .await
            .unwrap();
        assert_eq!(
            editor.test_buffer_line(),
            2,
            "j from the end of the declaration leaves the image line"
        );

        editor
            .test_execute_production_action(Action::MoveUp)
            .await
            .unwrap();
        assert_eq!(editor.test_buffer_line(), 1, "k from the next line returns");

        editor.current_buffer_mut().set(
            1,
            "![Red editing its Rust rendering pipeline with the project tree open beside the buffer](swatch.png)\n"
                .to_string(),
        );
        let focused = editor.window_mut();
        focused.cy = 1;
        focused.cx = 0;
        focused.vtop = 0;
        focused.skipcol = 0;
        editor.refresh_cursor_goal();
        let mut steps = 0;
        while editor.test_buffer_line() == 1 && steps < 8 {
            editor
                .test_execute_production_action(Action::MoveDown)
                .await
                .unwrap();
            steps += 1;
        }
        assert_eq!(
            editor.test_buffer_line(),
            2,
            "j walks the declaration wraps and then leaves the image in {steps} steps"
        );
        assert!(
            steps < 6,
            "image rows must not be extra j stops, took {steps}"
        );
        editor
            .test_execute_production_action(Action::MoveUp)
            .await
            .unwrap();
        assert_eq!(editor.test_buffer_line(), 1);
    }

    #[test]
    fn kitty_image_cells_stay_blank_when_a_popup_opens() {
        use std::collections::HashMap;

        use crate::{
            buffer::Buffer,
            config::{Config, KeyAction},
            editor::render_buffer::RenderBuffer,
            theme::{Style, Theme},
        };

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("swatch.png");
        let mut rgba = vec![0u8; 8 * 8 * 4];
        for y in 0..8 {
            for x in 0..8 {
                let index = (y * 8 + x) * 4;
                rgba[index] = 220;
                rgba[index + 1] = if y > 4 { 180 } else { 20 };
                rgba[index + 3] = 255;
            }
        }
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&rgba, 8, 8, image::ExtendedColorType::Rgba8)
            .unwrap();
        std::fs::write(&path, &png).unwrap();

        let mut config: Config = toml::from_str(include_str!("../../default_config.toml")).unwrap();
        config.lsp.servers.clear();
        config.clipboard.enabled = false;
        config.scrolloff = Some(0);
        config.markdown_images = MarkdownImagesMode::Kitty;
        let source = format!("hello\n![swatch]({})\n", path.display());
        let lsp = Box::new(crate::lsp::LspManager::new(config.lsp.clone()));
        let mut editor = crate::editor::Editor::with_size(
            lsp,
            80,
            16,
            config,
            Theme::default(),
            vec![Buffer::new(
                Some(dir.path().join("notes.md").display().to_string()),
                source,
            )],
        )
        .unwrap();
        editor.test_disable_terminal_output();
        let mut frame = RenderBuffer::new(80, 16, &Style::default());
        render_loaded(&mut editor, &mut frame);
        let screen = frame_text(&frame);
        assert!(!screen.contains("![swatch]"), "{screen}");
        assert!(
            !screen
                .chars()
                .any(|glyph| is_block_glyph(&glyph.to_string())),
            "graphics mode must not paint block cells under the image: {screen}"
        );

        editor.keymap_hint_prefix = vec!["g".to_string()];
        editor.waiting_key_action = Some(KeyAction::Nested(HashMap::from([(
            "j".to_string(),
            KeyAction::Single(crate::editor::Action::MoveScreenLineDown),
        )])));
        editor.keymap_hints_visible = true;
        editor.render(&mut frame).unwrap();
        let screen = frame_text(&frame);
        assert!(screen.contains("g · keymaps"), "{screen}");
        assert!(
            !screen
                .chars()
                .any(|glyph| is_block_glyph(&glyph.to_string())),
            "a popup must not switch the image to block glyphs: {screen}"
        );
    }

    fn is_block_glyph(text: &str) -> bool {
        matches!(
            text,
            "▀" | "▄"
                | "▌"
                | "▐"
                | "█"
                | "▖"
                | "▗"
                | "▘"
                | "▝"
                | "▚"
                | "▞"
                | "▛"
                | "▜"
                | "▙"
                | "▟"
        )
    }

    #[test]
    fn declaration_line_keeps_the_image_block_the_same_height() {
        use super::super::display_layout::{
            layout_lines_with_tables, BreakIndentOptions, LayoutConfig,
        };

        let plan = ImageLayout {
            rows: BTreeMap::from([(0, image_line_segments(0, 6, 10, false))]),
            raw_lines: BTreeSet::new(),
        };
        let lines = vec!["![alt](pic.png)\n".to_string(), "after\n".to_string()];
        let config = LayoutConfig {
            content_width: 40,
            height: 20,
            wrap: true,
            vtop: 0,
            vleft: 0,
            skipcol: 0,
            break_indent: BreakIndentOptions::disabled(),
        };
        let hidden = layout_lines_with_tables(
            &lines,
            2,
            config.clone(),
            None,
            None,
            None,
            None,
            Some(&plan),
            None,
        );
        let mut revealed_plan = plan;
        revealed_plan.raw_lines.insert(0);
        let revealed = layout_lines_with_tables(
            &lines,
            2,
            config.clone(),
            None,
            None,
            None,
            None,
            Some(&revealed_plan),
            None,
        );
        assert_eq!(hidden.rows.len(), revealed.rows.len());
        assert!(revealed.rows[0].image.is_none());
        assert!(revealed.rows[0].line == 0);
        assert!(revealed.rows[1].image.is_some());
        assert_eq!(revealed.rows[1].image.unwrap().index, 1);
        assert_eq!(hidden.rows.last().unwrap().line, 1);
        assert_eq!(revealed.rows.last().unwrap().line, 1);
        assert_eq!(
            hidden.rows.last().unwrap().row,
            revealed.rows.last().unwrap().row
        );

        let long = vec![
            "![swatch](/var/folders/cx/long-temp-name/swatch.png)\n".to_string(),
            "after\n".to_string(),
        ];
        let narrow = LayoutConfig {
            content_width: 20,
            ..config
        };
        let long_plan = ImageLayout {
            rows: BTreeMap::from([(0, image_line_segments(0, 6, 10, false))]),
            raw_lines: BTreeSet::new(),
        };
        let mut revealed_long_plan = ImageLayout {
            rows: long_plan.rows.clone(),
            raw_lines: long_plan.raw_lines.clone(),
        };
        revealed_long_plan.raw_lines.insert(0);
        let hidden_long = layout_lines_with_tables(
            &long,
            2,
            narrow.clone(),
            None,
            None,
            None,
            None,
            Some(&long_plan),
            None,
        );
        let revealed_long = layout_lines_with_tables(
            &long,
            2,
            narrow,
            None,
            None,
            None,
            None,
            Some(&revealed_long_plan),
            None,
        );
        assert_eq!(hidden_long.rows.len(), revealed_long.rows.len());
        assert!(revealed_long.rows[0].image.is_none());
        assert!(revealed_long.rows[1].image.is_none());
        let text_rows = revealed_long
            .rows
            .iter()
            .take_while(|row| row.line == 0 && row.image.is_none())
            .count();
        assert!(text_rows >= 2, "a long path wraps inside the block");
        assert_eq!(
            revealed_long.rows[text_rows].image.unwrap().index,
            u16::try_from(text_rows).unwrap()
        );
        assert_eq!(
            hidden_long.rows.last().unwrap().row,
            revealed_long.rows.last().unwrap().row
        );
    }

    #[test]
    fn keymap_popup_covers_halfblocks_and_the_image_returns() {
        use std::collections::HashMap;

        use crate::{
            buffer::Buffer,
            config::{Config, KeyAction},
            editor::render_buffer::RenderBuffer,
            theme::{Style, Theme},
        };

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("swatch.png");
        let mut rgba = vec![0u8; 8 * 40 * 4];
        for (index, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            pixel[usize::from(index % 2 == 0)] = 220;
            pixel[3] = 255;
        }
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&rgba, 8, 40, image::ExtendedColorType::Rgba8)
            .unwrap();
        std::fs::write(&path, &png).unwrap();

        let mut config: Config = toml::from_str(include_str!("../../default_config.toml")).unwrap();
        config.lsp.servers.clear();
        config.clipboard.enabled = false;
        config.scrolloff = Some(0);
        config.markdown_images = MarkdownImagesMode::Halfblocks;
        config.markdown_image_max_height = 14;
        let source = format!("![swatch]({})\nnotes\n", path.display());
        let lsp = Box::new(crate::lsp::LspManager::new(config.lsp.clone()));
        let mut editor = crate::editor::Editor::with_size(
            lsp,
            80,
            18,
            config,
            Theme::default(),
            vec![Buffer::new(
                Some(dir.path().join("notes.md").display().to_string()),
                source,
            )],
        )
        .unwrap();
        editor.test_disable_terminal_output();
        editor.window_mut().cy = 1;
        let mut frame = RenderBuffer::new(80, 18, &Style::default());
        render_loaded(&mut editor, &mut frame);
        let screen = frame_text(&frame);
        assert!(
            screen
                .chars()
                .any(|glyph| is_block_glyph(&glyph.to_string())),
            "{screen}"
        );
        assert!(!screen.contains("keymaps"), "{screen}");

        editor.keymap_hint_prefix = vec!["g".to_string()];
        editor.waiting_key_action = Some(KeyAction::Nested(HashMap::from([(
            "j".to_string(),
            KeyAction::Single(crate::editor::Action::MoveScreenLineDown),
        )])));
        editor.keymap_hints_visible = true;
        editor.render(&mut frame).unwrap();
        let screen = frame_text(&frame);
        assert!(
            screen.contains("g · keymaps"),
            "popup should paint over the image cells: {screen}"
        );
        assert!(
            image_hidden_by_overlays(
                crate::ui::ScreenRect {
                    x: 0,
                    y: 0,
                    width: frame.width,
                    height: frame.height,
                },
                &frame.overlay_rects,
            ),
            "the keymap popup should count as an overlay"
        );
        assert!(
            screen
                .chars()
                .any(|glyph| is_block_glyph(&glyph.to_string())),
            "{screen}"
        );
        for rect in &frame.overlay_rects {
            for y in rect.y..rect.y.saturating_add(rect.height) {
                for x in rect.x..rect.x.saturating_add(rect.width) {
                    let cell = &frame.cells[y * frame.width + x];
                    assert!(
                        matches!(cell.style.bg, Some(Color::Rgb { .. })),
                        "popup cell {x},{y} over the image needs an explicit background, got {:?}",
                        cell.style.bg
                    );
                }
            }
        }

        editor.keymap_hints_visible = false;
        editor.waiting_key_action = None;
        editor.keymap_hint_prefix.clear();
        editor.render(&mut frame).unwrap();
        let screen = frame_text(&frame);
        assert!(!screen.contains("keymaps"), "{screen}");
        assert!(
            screen
                .chars()
                .any(|glyph| is_block_glyph(&glyph.to_string())),
            "{screen}"
        );
    }

    fn frame_text(frame: &crate::editor::RenderBuffer) -> String {
        frame
            .cells
            .chunks(frame.width)
            .map(|row| {
                row.iter()
                    .map(|cell| cell.text.as_str())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn frame_row(frame: &crate::editor::RenderBuffer, needle: &str) -> usize {
        frame
            .cells
            .chunks(frame.width)
            .position(|row| {
                row.iter()
                    .map(|cell| cell.text.as_str())
                    .collect::<String>()
                    .contains(needle)
            })
            .unwrap_or_else(|| panic!("missing {needle} in {}", frame_text(frame)))
    }

    /// Draws the frame that follows once every image has loaded.
    fn render_loaded(editor: &mut crate::editor::Editor, frame: &mut crate::editor::RenderBuffer) {
        editor.render(frame).unwrap();
        editor.images.borrow_mut().store.finish_loading();
        editor.render(frame).unwrap();
    }

    /// An editor for a Kitty terminal, with a picture between two lines.
    fn editor_with_a_picture(dir: &Path) -> (crate::editor::Editor, crate::editor::RenderBuffer) {
        use crate::{buffer::Buffer, config::Config, theme::Theme};

        image::RgbaImage::from_pixel(100, 100, image::Rgba([220, 20, 20, 255]))
            .save(dir.join("red.png"))
            .unwrap();
        let mut config: Config = toml::from_str(include_str!("../../default_config.toml")).unwrap();
        config.lsp.servers.clear();
        config.clipboard.enabled = false;
        config.markdown_images = MarkdownImagesMode::Kitty;
        let mut editor = crate::editor::Editor::with_size(
            Box::new(crate::lsp::LspManager::new(config.lsp.clone())),
            80,
            20,
            config,
            Theme::default(),
            vec![Buffer::new(
                Some(dir.join("notes.md").display().to_string()),
                "before\n![red](red.png)\nafter\n".to_string(),
            )],
        )
        .unwrap();
        editor.test_disable_terminal_output();
        let frame = crate::editor::RenderBuffer::new(80, 20, &crate::theme::Style::default());
        (editor, frame)
    }

    #[test]
    fn moving_in_one_split_keeps_the_pictures_of_the_other() {
        let dir = tempfile::tempdir().unwrap();
        let (mut editor, mut frame) = editor_with_a_picture(dir.path());
        editor.window_manager.split_vertical(0).unwrap();
        render_loaded(&mut editor, &mut frame);
        let shown = |editor: &crate::editor::Editor| {
            let mut origins: Vec<_> = editor
                .images
                .borrow()
                .frame
                .native_images()
                .iter()
                .map(|image| image.origin)
                .collect();
            origins.sort_unstable();
            origins
        };
        let both = shown(&editor);
        assert_eq!(both.len(), 2, "{}", frame_text(&frame));

        editor.render_motion_frame(&mut frame).unwrap();
        assert_eq!(shown(&editor), both);
        editor.render_editor_windows_frame(&mut frame).unwrap();
        assert_eq!(shown(&editor), both);
    }

    #[test]
    fn rows_are_reserved_before_the_picture_is_ready() {
        let dir = tempfile::tempdir().unwrap();
        let (mut editor, mut frame) = editor_with_a_picture(dir.path());
        editor.render(&mut frame).unwrap();
        let after = frame_row(&frame, "after");
        assert!(after > 2, "{}", frame_text(&frame));
        assert!(!frame_text(&frame).contains("[image:"));
        assert!(editor.images.borrow().frame.native_images().is_empty());

        editor.images.borrow_mut().store.finish_loading();
        editor.render(&mut frame).unwrap();
        assert_eq!(frame_row(&frame, "after"), after, "nothing jumps");
        assert_eq!(editor.images.borrow().frame.native_images().len(), 1);

        // The owner of a detached session can't draw it, so it says what it is.
        editor.set_image_output(crate::images::ImageOutput::DetachedCells);
        editor.force_full_redraw = true;
        editor.layout_cache.borrow_mut().clear();
        editor.render(&mut frame).unwrap();
        assert!(frame_text(&frame).contains("[image: red (red.png)]"));
        assert_eq!(frame_row(&frame, "after"), 2, "no blank rows");
    }
}
