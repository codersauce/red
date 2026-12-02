//! Strict file-URI conversion for Husk workspaces.

use std::path::{Component, Path, PathBuf};

pub(crate) fn file_path(uri: &str) -> anyhow::Result<PathBuf> {
    use husk_ast::source::uri::{DecodeError, decode};
    let path = decode(uri).map_err(|e| match e {
        DecodeError::Scheme => anyhow::anyhow!("unsupported document URI `{uri}`"),
        DecodeError::Authority => anyhow::anyhow!("unsupported file URI authority in `{uri}`"),
        DecodeError::Escape => anyhow::anyhow!("invalid percent escape in `{uri}`"),
        DecodeError::Utf8 => anyhow::anyhow!("file URI is not UTF-8: `{uri}`"),
    })?;
    normalize(Path::new(&path))
}

pub(crate) fn file_uri(path: &Path) -> anyhow::Result<String> {
    husk_ast::source::uri::encode(&normalize(path)?)
        .ok_or_else(|| anyhow::anyhow!("UNC paths are not supported"))
}

fn normalize(path: &Path) -> anyhow::Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                anyhow::ensure!(
                    normalized.pop(),
                    "path escapes filesystem root: `{}`",
                    path.display()
                );
            }
            Component::Normal(value) => normalized.push(value),
        }
    }
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_unicode_and_reserved_bytes() {
        let path = std::env::temp_dir().join("café #1%.hk");
        let uri = file_uri(&path).expect("encode URI");

        assert!(uri.contains("caf%C3%A9%20%231%25.hk"));
        assert_eq!(file_path(&uri).expect("decode URI"), path);
    }
}
