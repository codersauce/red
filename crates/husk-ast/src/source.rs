//! Source coordinates and document identifiers shared by Husk and Red.
//!
//! A line index belongs to one revision. Supply the same text to each lookup.
//! Positions use zero-based UTF-16 units and include the empty line after a final LF.

pub mod uri;

use std::{ops::Range, sync::Arc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PositionError {
    MissingLine,
    OutsideLine,
    SplitSurrogate,
}

struct Utf16Cursor<'a> {
    text: &'a str,
    byte: usize,
    units: usize,
}

impl<'a> Utf16Cursor<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            byte: 0,
            units: 0,
        }
    }

    /// Look up nondecreasing offsets. A split surrogate leaves the cursor
    /// at the preceding scalar so subsequent positions can still resolve.
    fn advance_to(&mut self, offset: usize) -> Result<usize, PositionError> {
        debug_assert!(offset >= self.units);
        while self.units < offset {
            let ch = self.text[self.byte..]
                .chars()
                .next()
                .ok_or(PositionError::OutsideLine)?;
            if self.units + ch.len_utf16() > offset {
                return Err(PositionError::SplitSurrogate);
            }
            self.units += ch.len_utf16();
            self.byte += ch.len_utf8();
        }
        Ok(self.byte)
    }
}

/// Convert a UTF-16 offset in an arbitrary string to an exact UTF-8 boundary.
pub fn utf16_boundary(text: &str, offset: usize) -> Result<usize, PositionError> {
    Utf16Cursor::new(text).advance_to(offset)
}

fn line_content(text: &str) -> &str {
    let body = text.strip_suffix('\n').unwrap_or(text);
    body.strip_suffix('\r').unwrap_or(body)
}

fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut byte = 0;
    text.split('\n').map(move |line| {
        let start = byte;
        byte += line.len() + 1;
        (start, line)
    })
}

/// Byte offsets of all LF-delimited lines, including the initial and final empty lines.
pub fn line_starts(text: &str) -> impl Iterator<Item = usize> + '_ {
    lines(text).map(|(start, _)| start)
}

/// Look up a single position without allocating an index for the entire document.
pub fn utf16_byte_offset(
    text: &str,
    line: usize,
    character: usize,
) -> Result<usize, PositionError> {
    let (start, body) = lines(text).nth(line).ok_or(PositionError::MissingLine)?;
    Ok(start + utf16_boundary(line_content(body), character)?)
}

/// Resolve UTF-16 endpoints in one forward pass, using space proportional
/// to the number of requested ranges. Each endpoint is (line, UTF-16 column).
/// Results retain input order so each host can report its first validation error.
pub fn utf16_byte_ranges(
    text: &str,
    ranges: impl IntoIterator<Item = [(usize, usize); 2]>,
) -> Vec<[Result<usize, PositionError>; 2]> {
    let mut requests: Vec<_> = ranges.into_iter().flatten().enumerate().collect();
    requests.sort_unstable_by_key(|&(_, position)| position);
    let mut results = vec![[Err(PositionError::MissingLine); 2]; requests.len() / 2];
    let mut source = lines(text).enumerate();
    for group in requests.chunk_by(|(_, (a, _)), (_, (b, _))| a == b) {
        let (_, (line, _)) = group[0];
        let Some((_, (start, body))) = source.find(|(i, _)| *i == line) else {
            break;
        };
        let mut cursor = Utf16Cursor::new(line_content(body));
        for &(index, (_, column)) in group {
            results[index / 2][index % 2] = cursor.advance_to(column).map(|byte| start + byte);
        }
    }
    results
}

/// A zero-based line and UTF-16 code-unit position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

/// A half-open source range expressed in LSP positions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PositionRange {
    pub start: Position,
    pub end: Position,
}

/// Line starts for one immutable source revision.
#[derive(Debug, Clone)]
pub struct LineIndex {
    line_starts: Arc<[usize]>,
    text_len: usize,
}

impl LineIndex {
    #[must_use]
    pub fn new(text: &str) -> Self {
        Self {
            line_starts: line_starts(text).collect(),
            text_len: text.len(),
        }
    }

    /// Projects a UTF-8 byte boundary in the indexed text. Offsets past EOF clamp to EOF.
    #[must_use]
    pub fn position(&self, text: &str, byte: usize) -> Position {
        let byte = byte.min(self.text_len);
        let line = self.line_at(byte);
        let line_start = self.line_starts[line];
        let character = text[line_start..byte]
            .encode_utf16()
            .count()
            .try_into()
            .unwrap_or(u32::MAX);
        Position {
            line: line.try_into().unwrap_or(u32::MAX),
            character,
        }
    }

    #[must_use]
    pub fn byte_offset(&self, text: &str, position: Position) -> Option<usize> {
        self.byte_offset_at(
            text,
            usize::try_from(position.line).ok()?,
            usize::try_from(position.character).ok()?,
        )
        .ok()
    }

    /// Resolve a strict position with enough error context for the host protocol.
    fn byte_offset_at(
        &self,
        text: &str,
        line: usize,
        character: usize,
    ) -> Result<usize, PositionError> {
        let range = self.line_range(line).ok_or(PositionError::MissingLine)?;
        let body = line_content(&text[range.clone()]);
        Ok(range.start + utf16_boundary(body, character)?)
    }

    /// Index of the line containing this byte, clamped to the last line.
    pub fn line_at(&self, byte: usize) -> usize {
        self.line_starts.partition_point(|start| *start <= byte) - 1
    }

    /// Byte range including the line ending, if present.
    pub fn line_range(&self, line: usize) -> Option<Range<usize>> {
        let start = *self.line_starts.get(line)?;
        Some(
            start
                ..self
                    .line_starts
                    .get(line + 1)
                    .copied()
                    .unwrap_or(self.text_len),
        )
    }

    #[must_use]
    pub fn range(&self, text: &str, range: &std::ops::Range<usize>) -> PositionRange {
        PositionRange {
            start: self.position(text, range.start),
            end: self.position(text, range.end),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_and_single_offsets_match_indexed_lookups() {
        let text = "a😀b\r\n\nñ\n";
        let index = LineIndex::new(text);
        let ranges: Vec<_> = (0..=4)
            .rev()
            .flat_map(|l| (0..=5).rev().map(move |c| [(l, c), (l, c + 1)]))
            .collect();
        let results = utf16_byte_ranges(text, ranges.iter().copied());
        for (range, offsets) in ranges.into_iter().zip(results) {
            for ((line, column), result) in range.into_iter().zip(offsets) {
                assert_eq!(result, index.byte_offset_at(text, line, column));
                assert_eq!(result, utf16_byte_offset(text, line, column));
            }
        }
    }

    #[test]
    fn converts_utf16_positions_without_splitting_scalars() {
        let text = "a😀b\r\ncafé\n";
        let index = LineIndex::new(text);
        assert_eq!(
            index.byte_offset(
                text,
                Position {
                    line: 2,
                    character: 0
                }
            ),
            Some(text.len())
        );

        assert_eq!(
            index.position(text, "a😀".len()),
            Position {
                line: 0,
                character: 3,
            }
        );
        assert_eq!(
            index.byte_offset(
                text,
                Position {
                    line: 0,
                    character: 3,
                },
            ),
            Some("a😀".len())
        );
        assert_eq!(
            index.byte_offset(
                text,
                Position {
                    line: 0,
                    character: 2,
                },
            ),
            None
        );
        assert_eq!(
            index.byte_offset(
                text,
                Position {
                    line: 0,
                    character: 4,
                },
            ),
            Some("a😀b".len())
        );
        assert_eq!(
            index.byte_offset(
                text,
                Position {
                    line: 0,
                    character: 5,
                },
            ),
            None
        );
        assert_eq!(
            index.position(text, text.find("café").expect("fixture contains café")),
            Position {
                line: 1,
                character: 0,
            }
        );
    }
}
