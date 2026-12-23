//! File URI codec. Callers choose their lexical normalization and error reporting.
use std::path::Path;

/// Encode a caller-normalized absolute path. UNC paths have no supported encoding.
pub(crate) fn encode(path: &Path) -> Option<String> {
    let path = path.to_string_lossy();
    #[cfg(windows)]
    let path = {
        let path = path.replace('\\', "/");
        let path = path.strip_prefix("//?/").unwrap_or(&path).to_string();
        if path.starts_with("UNC/") || path.starts_with("//") {
            return None;
        }
        path
    };

    let mut uri = String::with_capacity(path.len() + 8);
    uri.push_str("file://");
    if !path.starts_with('/') {
        uri.push('/');
    }
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/' | b':') {
            uri.push(char::from(byte));
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            uri.push('%');
            uri.push(char::from(HEX[(byte >> 4) as usize]));
            uri.push(char::from(HEX[(byte & 0x0f) as usize]));
        }
    }
    Some(uri)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DecodeError {
    Scheme,
    Authority,
    Escape,
    Utf8,
}

/// Decode a file URI with an empty or localhost authority, preserving lexical components.
pub(crate) fn decode(uri: &str) -> Result<String, DecodeError> {
    let path = uri.strip_prefix("file://").ok_or(DecodeError::Scheme)?;
    let path = path.strip_prefix("localhost").unwrap_or(path);
    if !path.starts_with('/') {
        return Err(DecodeError::Authority);
    }

    let bytes = path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'%' {
            decoded.push(bytes[index]);
            index += 1;
            continue;
        }
        let Some(value) = bytes
            .get(index + 1..index + 3)
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        else {
            return Err(DecodeError::Escape);
        };
        decoded.push(value);
        index += 3;
    }

    let path = String::from_utf8(decoded).map_err(|_| DecodeError::Utf8)?;
    #[cfg(windows)]
    let path = path
        .strip_prefix('/')
        .filter(|path| path.as_bytes().get(1) == Some(&b':'))
        .map(|path| path.replace('/', "\\"))
        .unwrap_or(path);
    Ok(path)
}
