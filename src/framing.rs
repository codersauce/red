//! Bounded byte framing for asynchronous protocol streams.
//!
//! The reader retains at most the caller's limit (including the delimiter).
//! The protocol decides whether a partial final line is meaningful and whether
//! its connection can be reused after discarding the rest of a large frame.

use serde::Serialize;
use std::io;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LineEnd {
    Newline,
    Eof,
    Limit,
}

/// Append through the next newline. At EOF, the buffer may contain a final
/// partial line. At the limit, the first byte past the limit remains unread.
pub(crate) async fn read_line(
    reader: &mut (impl AsyncBufRead + Unpin),
    bytes: &mut Vec<u8>,
    limit: usize,
) -> io::Result<LineEnd> {
    let budget = limit.saturating_sub(bytes.len());
    (&mut *reader)
        .take(budget as u64)
        .read_until(b'\n', bytes)
        .await?;
    if bytes.last() == Some(&b'\n') {
        Ok(LineEnd::Newline)
    } else if bytes.len() == limit && !reader.fill_buf().await?.is_empty() {
        Ok(LineEnd::Limit)
    } else {
        Ok(LineEnd::Eof)
    }
}

/// Discard a line without allocating. Returns the number of bytes before
/// its newline, or None if the stream ended first.
pub(crate) async fn discard_line(
    reader: &mut (impl AsyncBufRead + Unpin),
) -> io::Result<Option<usize>> {
    let mut count = 0usize;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(None);
        }
        if let Some(end) = available.iter().position(|byte| *byte == b'\n') {
            reader.consume(end + 1);
            return Ok(Some(count.saturating_add(end)));
        }
        let length = available.len();
        reader.consume(length);
        count = count.saturating_add(length);
    }
}

pub(crate) fn json_line(value: &impl Serialize) -> serde_json::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub(crate) async fn write_frame(
    writer: &mut (impl AsyncWrite + Unpin),
    bytes: &[u8],
) -> io::Result<()> {
    writer.write_all(bytes).await?;
    writer.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::BufReader;

    #[tokio::test]
    async fn bounded_prefix_drain_and_final_line_reuse_a_fragmented_stream() {
        let mut reader = BufReader::with_capacity(2, &b"123456\n123\n1234"[..]);
        let mut line = Vec::new();
        assert_eq!(
            read_line(&mut reader, &mut line, 4).await.unwrap(),
            LineEnd::Limit
        );
        assert_eq!(line, b"1234");
        assert_eq!(discard_line(&mut reader).await.unwrap(), Some(2));
        line.clear();
        assert_eq!(
            read_line(&mut reader, &mut line, 4).await.unwrap(),
            LineEnd::Newline
        );
        assert_eq!(line, b"123\n");
        line.clear();
        assert_eq!(
            read_line(&mut reader, &mut line, 4).await.unwrap(),
            LineEnd::Eof
        );
        assert_eq!(line, b"1234");
    }
}
