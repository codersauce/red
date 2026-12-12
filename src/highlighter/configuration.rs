//! Line-local highlighting for generic configuration and INI-style files.
//! A viewport can start on any line. All offsets are UTF-8 byte positions.

use super::{push_style, Style, StyleInfo, Theme};

pub(super) struct Styles {
    comment: Option<Style>,
    todo: Option<Style>,
    string: Option<Style>,
    section: Option<Style>,
    key: Option<Style>,
}

impl Styles {
    pub(super) fn new(theme: &Theme) -> Self {
        Self {
            comment: theme.get_style("comment"),
            todo: theme
                .get_style("keyword.other.todo")
                .or_else(|| theme.get_style("keyword")),
            string: theme.get_style("string"),
            section: theme
                .get_style("entity.name.section")
                .or_else(|| theme.get_style("markup.heading"))
                .or_else(|| theme.get_style("keyword")),
            key: theme
                .get_style("property")
                .or_else(|| theme.get_style("variable.other.property"))
                .or_else(|| theme.get_style("variable.object.property"))
                .or_else(|| theme.get_style("keyword")),
        }
    }

    pub(super) fn highlight(&self, text: &str, ini: bool) -> Vec<StyleInfo> {
        let mut spans = Vec::new();
        let mut offset = 0;
        for row in text.split_inclusive('\n') {
            let line = row.trim_end_matches(['\r', '\n']);
            let mut cursor = if ini {
                self.ini_prefix(line, offset, &mut spans)
            } else {
                0
            };
            let bytes = line.as_bytes();
            // A failed search proves that the rest of this line contains
            // no unescaped closer of that kind. Avoid rescanning a long
            // unterminated string for each escaped quote.
            let mut unmatched = [false; 2];
            while let Some(&byte) = bytes.get(cursor) {
                if (byte == b'#' || (ini && byte == b';'))
                    && (cursor == 0 || bytes[cursor - 1].is_ascii_whitespace())
                {
                    self.comment(&line[cursor..], offset + cursor, &mut spans);
                    break;
                }
                let kind = usize::from(byte == b'"');
                if matches!(byte, b'\'' | b'"') && !unmatched[kind] {
                    if let Some(end) = quote_end(bytes, cursor, byte) {
                        push_style(
                            self.string.as_ref(),
                            offset + cursor..offset + end,
                            &mut spans,
                        );
                        cursor = end;
                        continue;
                    }
                    unmatched[kind] = true;
                }
                cursor += 1;
            }
            offset += row.len();
        }
        spans
    }

    fn comment(&self, text: &str, start: usize, spans: &mut Vec<StyleInfo>) {
        push_style(self.comment.as_ref(), start..start + text.len(), spans);
        let mut offset = 0;
        for part in text.split_inclusive(|c: char| !c.is_alphanumeric() && c != '_') {
            let word = part.trim_end_matches(|c: char| !c.is_alphanumeric() && c != '_');
            if matches!(word, "TODO" | "FIXME" | "XXX") {
                let at = start + offset;
                push_style(self.todo.as_ref(), at..at + word.len(), spans);
            }
            offset += part.len();
        }
    }

    fn ini_prefix(&self, line: &str, offset: usize, spans: &mut Vec<StyleInfo>) -> usize {
        let trimmed = line.trim_start();
        let at = line.len() - trimmed.len();
        if trimmed.starts_with('[') {
            if let Some(end) = trimmed.find(']') {
                push_style(
                    self.section.as_ref(),
                    offset + at..offset + at + end + 1,
                    spans,
                );
                return at + end + 1;
            }
        } else if !trimmed.starts_with(['#', ';']) {
            if let Some(split) = trimmed.find(['=', ':']) {
                let key = trimmed[..split].trim_end();
                push_style(
                    self.key.as_ref(),
                    offset + at..offset + at + key.len(),
                    spans,
                );
                return at + split + 1;
            }
        }
        0
    }
}

fn quote_end(bytes: &[u8], start: usize, quote: u8) -> Option<usize> {
    let mut at = start + 1;
    while let Some(&c) = bytes.get(at) {
        if c == quote {
            return Some(at + 1);
        }
        at += if c == b'\\' { 2 } else { 1 };
    }
    None
}
