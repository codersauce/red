//! Bounded response bodies shared by plugin and release downloads.

use anyhow::Result;

/// Count bytes before delivering each chunk, including on responses with
/// no declared length. Callers retain URL, status and integrity policies.
pub(crate) async fn receive(
    mut response: reqwest::Response,
    maximum: u64,
    limit_message: &str,
    mut deliver: impl FnMut(&[u8]) -> Result<()>,
) -> Result<u64> {
    let check = |len| -> Result<()> {
        anyhow::ensure!(len <= maximum, "{limit_message}");
        Ok(())
    };
    if let Some(len) = response.content_length() {
        check(len)?;
    }
    let mut received = 0u64;
    while let Some(chunk) = response.chunk().await? {
        received = received.saturating_add(chunk.len() as u64);
        check(received)?;
        deliver(&chunk)?;
    }
    Ok(received)
}

pub(crate) async fn bytes(
    response: reqwest::Response,
    maximum: u64,
    limit_message: &str,
) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    receive(response, maximum, limit_message, |chunk| {
        body.extend_from_slice(chunk);
        Ok(())
    })
    .await?;
    Ok(body)
}

pub(crate) fn valid_sha256(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
}
