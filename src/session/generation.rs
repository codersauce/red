//! Select the newest usable snapshot and protect generations written by newer Red versions.

use std::{
    fs::File,
    io::{self, BufReader, Read, Seek},
};

use serde::de::{IgnoredAny, MapAccess, Visitor};

use super::{SessionSnapshot, MAX_SESSION_SNAPSHOT_BYTES, SESSION_SCHEMA_VERSION};

pub(super) const LATEST: &str = "latest.json";
pub(super) const PREVIOUS: &str = "previous.json";

#[derive(Clone, Copy)]
pub(super) enum Access {
    Recover,
    Rotate,
}

pub(super) struct Generation {
    pub(super) snapshot: SessionSnapshot,
    pub(super) is_latest: bool,
}

pub(super) fn select(
    access: Access,
    open: impl Fn(&str) -> io::Result<File>,
) -> anyhow::Result<Option<Generation>> {
    use io::ErrorKind::{InvalidData, NotFound};
    let read = |name| open(name).and_then(|file| decode(file, access));
    let latest_error = match read(LATEST) {
        Ok(snapshot) => {
            if matches!(access, Access::Rotate) {
                // This slot will be removed. Inspect only its version.
                if let Err(error) = open(PREVIOUS).and_then(inspect_before_rotation) {
                    if !matches!(error.kind(), InvalidData | NotFound) {
                        return Err(error.into());
                    }
                }
            }
            return Ok(Some(Generation {
                snapshot,
                is_latest: true,
            }));
        }
        Err(error) if matches!(error.kind(), InvalidData | NotFound) => error,
        Err(error) => return Err(error.into()),
    };
    match read(PREVIOUS) {
        Ok(snapshot) => Ok(Some(Generation {
            snapshot,
            is_latest: false,
        })),
        Err(error) if error.kind() == NotFound && latest_error.kind() == NotFound => Ok(None),
        Err(previous_error) => {
            let message = match access {
                Access::Recover => "latest session snapshot is invalid",
                Access::Rotate => "cannot replace the latest session snapshot",
            };
            anyhow::bail!("{message} ({latest_error}); last known-good snapshot is unavailable ({previous_error})")
        }
    }
}

/// Reads one snapshot for recovery, without falling back to another.
pub(super) fn read(file: File) -> io::Result<SessionSnapshot> {
    decode(file, Access::Recover)
}

fn ensure_supported(version: u64, access: Access) -> io::Result<()> {
    if version > u64::from(SESSION_SCHEMA_VERSION) {
        let kind = match access {
            Access::Recover => io::ErrorKind::InvalidData,
            Access::Rotate => io::ErrorKind::Unsupported,
        };
        return Err(io::Error::new(kind,format!(
            "session snapshot version {version} is newer than supported version {SESSION_SCHEMA_VERSION}"
        )));
    }
    Ok(())
}

// Red writes version and cwd before buffers. Stop as soon as the requested
// field is found so rotation and history can skip decoding buffer contents.
// Use Serde to skip reordered keys and future fields.
struct PrefixField<T> {
    name: &'static str,
    value: Option<T>,
}

impl<'de, T: serde::Deserialize<'de>> Visitor<'de> for &mut PrefixField<T> {
    type Value = ();

    fn expecting(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt.write_str("a snapshot object")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
        while let Some(field) = map.next_key::<String>()? {
            if field == self.name {
                self.value = Some(map.next_value()?);
                break;
            }
            map.next_value::<IgnoredAny>()?;
        }
        Ok(())
    }
}

/// Read only the header of a saved session. The early return leaves the
/// rest of the JSON object unread, just like the rotation check below.
pub(super) fn workspace_path(file: File) -> Option<std::path::PathBuf> {
    use serde::Deserializer;
    regular_len(&file).ok()?;
    let mut probe = PrefixField {
        name: "cwd",
        value: None,
    };
    let mut json = serde_json::Deserializer::from_reader(BufReader::new(file.take(64 * 1024)));
    let _ = json.deserialize_map(&mut probe);
    probe.value
}

fn regular_len(file: &File) -> io::Result<u64> {
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "session snapshot is not a regular file",
        ));
    }
    Ok(metadata.len())
}

fn inspect_before_rotation(file: File) -> io::Result<()> {
    let len = regular_len(&file)?;
    check_prefix(BufReader::new(file), len, MAX_SESSION_SNAPSHOT_BYTES)
}

fn check_prefix(reader: impl Read, length: u64, limit: u64) -> io::Result<()> {
    use serde::Deserializer;
    let mut probe = PrefixField {
        name: "version",
        value: None,
    };
    let mut prefix = reader.take(limit);
    let mut json = serde_json::Deserializer::from_reader(&mut prefix);
    // Ending the visitor early can leave a comma in the input. A malformed
    // remainder is irrelevant here. Preserve a version already recognized.
    if let Err(error) = json.deserialize_map(&mut probe) {
        if error.is_io() {
            return Err(error.into());
        }
    }
    if prefix.limit() == 0 && length > limit {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "cannot determine session snapshot version within recovery limit",
        ));
    }
    if let Some(version) = probe.value {
        ensure_supported(version, Access::Rotate)?;
    }
    Ok(())
}

pub(super) fn decode(mut file: File, access: Access) -> io::Result<SessionSnapshot> {
    let length = regular_len(&file)?;
    let decoded =
        crate::file_io::read_bounded_bytes(&mut file, length, MAX_SESSION_SNAPSHOT_BYTES)?
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                "session snapshot exceeds the {MAX_SESSION_SNAPSHOT_BYTES}-byte recovery limit"
            ),
                )
            })
            .and_then(|bytes| {
                serde_json::from_slice(&bytes)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
            });
    if matches!(access, Access::Rotate)
        && matches!(&decoded,Err(e) if e.kind()==io::ErrorKind::InvalidData)
    {
        // A new schema can change the required fields as well as the version.
        file.rewind()?;
        check_prefix(BufReader::new(file), length, MAX_SESSION_SNAPSHOT_BYTES)?;
    }
    let mut snapshot: SessionSnapshot = decoded?;
    snapshot.bring_back_later_agent();
    ensure_supported(u64::from(snapshot.version), access)?;
    validate_snapshot(snapshot).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn validate_snapshot(mut snapshot: SessionSnapshot) -> anyhow::Result<SessionSnapshot> {
    anyhow::ensure!(
        snapshot.version > 0,
        "session snapshot version must be positive"
    );
    anyhow::ensure!(
        !snapshot.buffers.is_empty(),
        "session snapshot contains no buffers"
    );
    for buffer in &mut snapshot.buffers {
        // The text is stored on its own, so it is worth more than its broken undo steps.
        if let Err(error) = buffer.undo_history.validate() {
            crate::log!(
                "Dropped the undo steps of session snapshot buffer {}: {error}",
                buffer.index
            );
            buffer.undo_history = Default::default();
        }
    }
    snapshot.inline_history.validate()?;
    // Versions in the supported range use serde defaults as their migration path.
    snapshot.version = SESSION_SCHEMA_VERSION;
    Ok(snapshot)
}

#[test]
fn indeterminate_version_beyond_the_read_limit_blocks_rotation() {
    let bytes = br#"{"old_field":[],"version":120}"#;
    let error = check_prefix(bytes.as_slice(), bytes.len() as u64, 12).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
}
