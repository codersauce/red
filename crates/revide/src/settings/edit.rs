//! Only the standalone settings file belongs to this dialog.
use super::{Settings, Source};
use anyhow::{ensure, Context, Result};
use red::config::{set_config_value, write_config_atomically, LoadedConfig};
use std::collections::{BTreeMap, BTreeSet};
use toml_edit::{DocumentMut, Item, Table};

/// Use the same field names as serde and the dialog, including cursor.*.
fn fields(mut table: toml::Table) -> toml::Table {
    if let Some(toml::Value::Table(cursor)) = table.remove("cursor") {
        table.extend(cursor.into_iter().map(|(k, v)| (format!("cursor.{k}"), v)));
    }
    table
}

impl Source {
    fn locks(&self, loaded: &LoadedConfig) -> BTreeMap<String, String> {
        let mut locks = BTreeMap::new();
        for (key, _) in fields(loaded.config.revide.clone()) {
            locks.insert(key, "config.toml".into());
        }
        for value in loaded.cli_overrides() {
            if let Some(toml::Value::Table(table)) = value.get("revide") {
                for (key, _) in fields(table.clone()) {
                    locks.insert(key, "launch flags".into());
                }
            }
        }
        for (key, supplied) in [
            ("font", self.args.font.is_some()),
            ("font_size", self.args.font_size.is_some()),
            ("font_weight", self.args.font_weight.is_some()),
            ("motion", self.args.no_motion),
            ("cursor.vfx_mode", !self.args.cursor_effect.is_empty()),
        ] {
            if supplied {
                locks.insert(key.into(), "launch flags".into());
            }
        }
        locks
    }

    pub fn editable(&self) -> Result<(Settings, BTreeMap<String, String>)> {
        let loaded = self.checked_load()?;
        Ok((self.settings(&loaded)?, self.locks(&loaded)))
    }

    /// Merge just the user's edits into the latest text under Red's file lock.
    /// Recheck overrides and detect conflicting edits before publishing.
    pub fn save(&self, base: &Settings, draft: &Settings) -> Result<Settings> {
        if base == draft {
            return Ok(self.editable()?.0);
        }
        if draft.default_directory != base.default_directory {
            ensure!(
                crate::launcher::start_dir(&draft.default_directory).is_some(),
                "Choose an existing folder. Use an absolute path or ~/…"
            );
        }
        let base = fields(toml::Table::try_from(base)?);
        let draft = fields(toml::Table::try_from(draft)?);
        let mut result = None;
        write_config_atomically(self.path(), |text| {
            let loaded = self.checked_load()?;
            if let (Ok(sidecar), Ok(shared)) = (
                self.path().canonicalize(),
                loaded.source_path().canonicalize(),
            ) {
                ensure!(
                    sidecar != shared,
                    "revide.toml and config.toml point to the same file"
                );
            }
            let locks = self.locks(&loaded);
            let current = fields(toml::Table::try_from(self.resolve(&loaded, text)?)?);
            let keys: BTreeSet<_> = base.keys().chain(draft.keys()).collect();
            let mut doc: DocumentMut = text.parse()?;
            for key in keys {
                let new = draft.get(key);
                if base.get(key) == new {
                    continue;
                }
                if let Some(owner) = locks.get(key) {
                    anyhow::bail!("{key} is controlled by {owner}. Reload settings before saving.");
                }
                if current.get(key) == new {
                    continue;
                }
                ensure!(
                    current.get(key) == base.get(key),
                    "{key} changed on disk. Reload settings before saving."
                );
                if let Some(value) = new {
                    set(&mut doc, key, value)?;
                } else {
                    // Returning the font to the system default removes its key.
                    // Keep comments attached to the removed assignment in place.
                    doc = remove(&doc, key)?;
                }
            }
            let updated = doc.to_string();
            result = Some(self.resolve(&loaded, &updated)?);
            Ok(updated)
        })?;
        result.context("Settings update did not run")
    }
}

fn set(doc: &mut DocumentMut, key: &str, value: &toml::Value) -> Result<()> {
    let value: toml_edit::Value = value.to_string().parse()?;
    if let Some(field) = key.strip_prefix("cursor.") {
        if !doc.contains_key("cursor") {
            doc["cursor"] = Item::Table(Table::new());
        }
        let cursor = doc["cursor"]
            .as_table_like_mut()
            .context("Expected a cursor table")?;
        set_config_value(cursor, field, value)
    } else {
        set_config_value(doc.as_table_mut(), key, value)
    }
}

fn remove(doc: &DocumentMut, key: &str) -> Result<DocumentMut> {
    let mut text = doc.to_string();
    let parsed = toml_edit::ImDocument::parse(&text)?;
    let start = parsed
        .key(key)
        .and_then(|k| k.span())
        .context("Missing setting")?
        .start;
    let end = parsed[key].span().context("Missing setting value")?.end;
    let start = text[..start].rfind('\n').map_or(0, |p| p + 1);
    let end = text[end..].find(['#', '\n']).map_or(text.len(), |p| {
        let offset = end + p;
        offset + usize::from(text.as_bytes()[offset] == b'\n')
    });
    text.replace_range(start..end, "");
    Ok(text.parse()?)
}

#[cfg(test)]
mod tests {
    use crate::{
        effects::Effect,
        settings::{tests::source, Overrides},
    };
    use std::fs;

    #[test]
    fn starting_folder_and_recents_round_trip_without_changing_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let src = source(dir.path(), Overrides::default());
        let cwd = std::env::current_dir().unwrap();
        let (base, _) = src.editable().unwrap();
        assert_eq!(base.default_directory, "~");
        assert!(base.remember_workspaces);
        let mut draft = base.clone();
        draft.default_directory = "relative".into();
        assert!(src.save(&base, &draft).is_err());
        assert!(!src.path().exists());
        draft.default_directory = dir.path().display().to_string();
        draft.remember_workspaces = false;
        assert_eq!(src.save(&base, &draft).unwrap(), draft);
        assert_eq!(src.editable().unwrap().0, draft);
        assert_eq!(std::env::current_dir().unwrap(), cwd);
        fs::write(
            dir.path().join("config.toml"),
            "[revide]\ndefault_directory='~'",
        )
        .unwrap();
        let (overridden, locks) = src.editable().unwrap();
        assert_eq!(overridden.default_directory, "~");
        assert_eq!(locks["default_directory"], "config.toml");
        assert!(src.save(&overridden, &draft).is_err());
    }

    #[test]
    fn save_only_edits_changed_fields_and_merges_concurrent_edits() {
        let dir = tempfile::tempdir().unwrap();
        let mut src = source(dir.path(), Overrides::default());
        let old = "# Revide\r\nfont='Maple Mono' # editor\r\n\r\n[cursor]\r\ntrail_size = 1.0 # stretch\r\nvfx_mode='railgun'\r\n";
        fs::write(src.path(), old).unwrap();
        let base = src.reload().unwrap().unwrap();
        let mut draft = base.clone();
        draft.cursor.trail_size = 0.75;
        let other = old.replace("Maple Mono", "Menlo");
        fs::write(src.path(), &other).unwrap();
        let saved = src.save(&base, &draft).unwrap();
        assert_eq!(
            fs::read_to_string(src.path()).unwrap(),
            other.replace("1.0", "0.75")
        );
        assert_eq!(saved.font.as_deref(), Some("Menlo"));
        assert_eq!(src.reload().unwrap().unwrap(), saved);
        assert_eq!(src.editable().unwrap().0, saved);

        let mut draft = saved.clone();
        draft.font = None;
        assert_eq!(src.save(&saved, &draft).unwrap(), draft);
        let no_font = fs::read_to_string(src.path()).unwrap();
        assert!(no_font.starts_with("# Revide\r\n# editor\r\n"));
        assert!(!no_font.contains("font"));
    }

    #[test]
    fn edits_support_missing_dotted_and_inline_tables() {
        let dir = tempfile::tempdir().unwrap();
        let src = source(dir.path(), Overrides::default());
        for text in [
            None,
            Some("cursor.vfx_mode='ripple'\n"),
            Some("cursor={vfx_mode='ripple'}\n"),
        ] {
            if let Some(text) = text {
                fs::write(src.path(), text).unwrap();
            }
            let base = src.editable().unwrap().0;
            let mut draft = base.clone();
            draft.font_size = 21.5;
            draft.cursor.vfx_mode = vec![Effect::Railgun, Effect::PixieDust];
            draft.cursor.smooth_blink = true;
            assert_eq!(src.save(&base, &draft).unwrap(), draft);
            assert_eq!(src.editable().unwrap().0, draft);
            let saved = fs::read_to_string(src.path()).unwrap();
            assert!(!saved.contains("font_weight"));
            assert!(!saved.contains("motion"));
        }
    }

    #[test]
    fn detect_overrides_even_when_they_match_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let src = source(
            dir.path(),
            Overrides {
                font_weight: Some(400),
                config: vec![
                    "revide.cursor.vfx_mode=railgun".into(),
                    "[revide]\nfont_size=16".into(),
                ],
                ..Overrides::default()
            },
        );
        let shared = "[revide]\nfont_size=16\n[revide.cursor]\ntrail_size=1.0\n";
        fs::write(&src.paths[0], shared).unwrap();
        let (base, locks) = src.editable().unwrap();
        assert_eq!(locks.len(), 4);
        assert_eq!(locks["cursor.vfx_mode"], "launch flags");
        assert_eq!(locks["cursor.trail_size"], "config.toml");
        assert_eq!(locks["font_size"], "launch flags");
        assert_eq!(locks["font_weight"], "launch flags");
        let mut draft = base.clone();
        draft.font_weight = 500;
        assert!(src.save(&base, &draft).is_err());
        assert!(!src.path().exists());
        draft = base.clone();
        draft.motion = false;
        assert_eq!(src.save(&base, &draft).unwrap(), draft);
        assert_eq!(fs::read_to_string(src.path()).unwrap(), "motion = false\n");
        assert_eq!(fs::read_to_string(&src.paths[0]).unwrap(), shared);
    }

    #[cfg(unix)]
    #[test]
    fn save_follows_a_symlink_without_replacing_it_or_editing_the_shared_config() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let src = source(dir.path(), Overrides::default());
        let actual = dir.path().join("desktop.toml");
        fs::write(&actual, "").unwrap();
        fs::set_permissions(&actual, fs::Permissions::from_mode(0o640)).unwrap();
        symlink(&actual, src.path()).unwrap();
        let base = src.editable().unwrap().0;
        let mut draft = base.clone();
        draft.motion = false;
        assert_eq!(src.save(&base, &draft).unwrap(), draft);
        assert_eq!(fs::read_link(src.path()).unwrap(), actual);
        assert_eq!(
            fs::metadata(&actual).unwrap().permissions().mode() & 0o777,
            0o640
        );

        fs::write(&actual, "").unwrap();
        symlink(&actual, &src.paths[0]).unwrap();
        assert!(src.save(&base, &draft).is_err());
        assert_eq!(fs::read_to_string(&actual).unwrap(), "");
    }

    #[test]
    fn malformed_stale_or_newly_overridden_edits_never_write() {
        let dir = tempfile::tempdir().unwrap();
        let src = source(dir.path(), Overrides::default());
        let base = src.editable().unwrap().0;
        let mut draft = base.clone();
        draft.font_size = 70.;
        assert!(src.save(&base, &draft).is_err());
        assert!(!src.path().exists());
        draft.font_size = 24.;
        draft.cursor.animation_length = 0.25;
        for (text, shared) in [
            ("[cursor\n", ""),
            ("padding = -1\n", ""),
            ("font_size=19", ""),
            ("", "[revide]\nfont_size=18"),
            ("", "[revide"),
        ] {
            fs::write(src.path(), text).unwrap();
            fs::write(&src.paths[0], shared).unwrap();
            assert!(src.save(&base, &draft).is_err());
            assert_eq!(fs::read_to_string(src.path()).unwrap(), text);
        }
    }
}
