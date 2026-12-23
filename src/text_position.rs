//! Conversions between UTF-16 positions and UTF-8 byte offsets.
//!
//! Positions use zero-based UTF-16 units and include the empty line after a final LF.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PositionError {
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
pub(crate) fn utf16_boundary(text: &str, offset: usize) -> Result<usize, PositionError> {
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
pub(crate) fn line_starts(text: &str) -> impl Iterator<Item = usize> + '_ {
    lines(text).map(|(start, _)| start)
}

/// Look up a single position without allocating an index for the entire document.
pub(crate) fn utf16_byte_offset(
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
pub(crate) fn utf16_byte_ranges(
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_offsets_match_single_lookups_in_input_order() {
        let text = "a😀b\r\n\nñ\n";
        let ranges: Vec<_> = (0..=4)
            .rev()
            .flat_map(|l| (0..=5).rev().map(move |c| [(l, c), (l, c + 1)]))
            .collect();
        let results = utf16_byte_ranges(text, ranges.iter().copied());
        assert_eq!(results.len(), ranges.len());
        for (range, offsets) in ranges.into_iter().zip(results) {
            for ((line, column), result) in range.into_iter().zip(offsets) {
                assert_eq!(result, utf16_byte_offset(text, line, column));
            }
        }
    }

    #[test]
    fn converts_utf16_positions_without_splitting_scalars() {
        use PositionError::*;
        let text = "a😀b\r\ncafé\n";
        for (line, column, expected) in [
            (0, 3, Ok("a😀".len())),
            (0, 2, Err(SplitSurrogate)),
            (0, 4, Ok("a😀b".len())),
            // The line ending is not part of the line.
            (0, 5, Err(OutsideLine)),
            (1, 4, Ok(text.len() - 1)),
            (2, 0, Ok(text.len())),
            (3, 0, Err(MissingLine)),
        ] {
            assert_eq!(utf16_byte_offset(text, line, column), expected);
        }
        assert_eq!(
            line_starts(text).collect::<Vec<_>>(),
            [0, "a😀b\r\n".len(), text.len()]
        );
    }
}
