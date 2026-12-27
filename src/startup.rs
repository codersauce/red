//! Shared startup for the terminal and native frontends.
use crate::{
    assets,
    buffer::Buffer,
    cli::Args,
    config::{Config, ConfigDiagnosticSeverity, ConfigRecovery, KeyAction, Keys, LoadedConfig},
    editor::{Action, Editor},
    logger::Logger,
    lsp::{LspClient, LspManager},
    preferences::PreferencesStore,
    session::{SessionStore, WorkspaceSession},
    theme::{parse_vscode_theme_contents, Theme},
    utils::expand_user_path,
    LOGGER,
};
use std::{
    fs,
    path::{Path, PathBuf},
};
fn session_root(config_dir: &Path) -> PathBuf {
    // The config directory may be a user-managed symlink. Resolve it before
    // the snapshot store's no-follow traversal of the sessions directory.
    config_dir
        .canonicalize()
        .unwrap_or_else(|_| config_dir.to_path_buf())
        .join("sessions")
}

/// A native frontend supplies the measured grid. Terminal startup queries the TTY.
pub async fn prepare_editor(args: &Args, grid: Option<(usize, usize)>) -> anyhow::Result<Editor> {
    let loaded = Config::load_user_file(&Config::path("config.toml"), &args.config_overrides)?;
    prepare_configured_editor(args, grid, loaded).await
}

/// Revide needs its font settings before it can measure the initial grid.
/// Consume the same configuration snapshot when constructing its editor.
pub async fn prepare_configured_editor(
    args: &Args,
    grid: Option<(usize, usize)>,
    loaded: LoadedConfig,
) -> anyhow::Result<Editor> {
    fs::create_dir_all(Config::config_dir())?;
    let config_file = Config::path("config.toml");
    let preferences_file = Config::path("preferences.json");
    let first_launch = !config_file.exists() && !preferences_file.exists();

    let (mut loaded, theme, logger) = finalize_runtime_config(loaded)?;
    loaded.config.disable_plugin_typecheck = args.no_typecheck;
    LOGGER.get_or_init(|| logger);
    let preferences = PreferencesStore::load(preferences_file);

    loaded.config.startup_file_count = args.files.len();
    loaded.config.startup_session_resumed = args.resume;

    if let Some(root) = &args.root {
        // change to root directory
        std::env::set_current_dir(root)?;
    }

    let session_root = session_root(&Config::config_dir());
    let (resumed_store, resumed_session) = if args.resume {
        let (store, snapshot) = SessionStore::resume_for_editor(&session_root)?;
        if !snapshot.cwd.is_empty() {
            std::env::set_current_dir(&snapshot.cwd)?;
        }
        (Some(store), Some(snapshot))
    } else {
        (None, None)
    };
    let workspace = std::env::current_dir()?.canonicalize()?;
    let mut workspace_session = WorkspaceSession::new(&Config::config_dir(), workspace);
    let workspace_snapshot = if let Some(resumed) = &resumed_session {
        if let Err(error) = workspace_session.claim_for_resume(resumed) {
            eprintln!("Could not claim the workspace session: {error}");
        }
        None
    } else if args.files.is_empty() {
        match workspace_session.claim_and_load() {
            Ok(snapshot) => snapshot,
            Err(error) => {
                eprintln!("Could not restore the workspace session: {error}");
                None
            }
        }
    } else {
        None
    };
    loaded.config.startup_session_resumed |= workspace_snapshot.is_some();
    let (session_store, left_unsaved_work) = match (&args.core_session, resumed_store) {
        (Some(session), _) => SessionStore::for_detached_owner(&session_root, session)?,
        (None, Some(store)) => (store, false),
        (None, None) => (SessionStore::for_new_editor(&session_root)?, false),
    };

    let lsp = Box::new(LspManager::new(loaded.config.lsp.clone())) as Box<dyn LspClient>;

    let mut buffers = Vec::new();
    if let Some(snapshot) = &resumed_session {
        buffers = Editor::buffers_from_session_snapshot(snapshot);
        anyhow::ensure!(!buffers.is_empty(), "session snapshot contains no buffers");
    } else if args.files.is_empty() {
        if let Some(snapshot) = &workspace_snapshot {
            buffers = Editor::buffers_from_session_snapshot(snapshot);
        }
        if buffers.is_empty() {
            buffers.push(Buffer::new(None, String::new()));
        }
    } else {
        buffers = load_startup_buffers(&args.files).await?;
    }

    let diagnostics = std::mem::take(&mut loaded.diagnostics);
    let recovery = loaded.recovery;
    let restored_session = loaded.config.startup_session_resumed;
    let mut editor = if let Some((width, height)) = grid {
        use crate::clipboard::ClipboardBackend;
        match loaded.config.clipboard.backend {
            ClipboardBackend::Auto => loaded.config.clipboard.backend = ClipboardBackend::Native,
            ClipboardBackend::Osc52 => loaded.config.clipboard.enabled = false,
            _ => {}
        }
        Editor::with_size_and_preferences(
            lsp,
            width,
            height,
            loaded.config,
            theme,
            buffers,
            preferences,
        )?
    } else {
        Editor::new_with_preferences(lsp, loaded.config, theme, buffers, preferences)?
    };
    if !args.files.is_empty() && !restored_session {
        editor.user_opened_file(None);
    }
    editor.enable_first_launch_welcome(first_launch && !restored_session);
    editor.set_language_reload_source(config_file, args.config_overrides.clone());
    editor.set_config_diagnostics(diagnostics, recovery);
    if let Some(snapshot) = &resumed_session {
        editor.suppress_startup_whats_new();
        for divergence in editor.restore_session_snapshot(snapshot)? {
            eprintln!(
                "Recovered {} with external disk changes:\n{}",
                divergence.path, divergence.diff
            );
        }
    }
    editor.set_workspace_session(workspace_session, workspace_snapshot.as_ref());
    editor.enable_diagnostic_cache(Config::path("cache/lsp-diagnostics"));
    editor.enable_agent_continuity(Config::path("agent/conversations"));
    if grid.is_none() {
        editor.enable_update_checks(Config::path("cache/updates"));
    }
    editor.set_session_store(session_store);
    let unsaved_work = crate::session::cleanup::start(session_root);
    if left_unsaved_work {
        editor.report_unsaved_work();
    } else if !args.resume {
        editor.unsaved_work = Some(unsaved_work);
    }

    Ok(editor)
}

pub fn finalize_runtime_config(
    mut loaded: LoadedConfig,
) -> anyhow::Result<(LoadedConfig, Theme, Option<Logger>)> {
    let config_dir = Config::config_dir();
    anyhow::ensure!(cfg!(feature = "helix") || loaded.config.editing_model != crate::config::EditingModel::Helix,
        "Helix editing requires a Red build with the helix feature. Select vim or rebuild with --features helix.");
    let packages = crate::language::active_packages(&mut loaded, &config_dir);
    for package in &packages {
        let manifest = &package.manifest;
        apply_plugin_default_keymaps(&mut loaded.config.keys, &manifest.keymaps);
        let entrypoint = manifest.script_entry(&package.root).or_else(|| {
            manifest.rpc.is_some().then(|| {
                package
                    .root
                    .join(crate::plugin::package::PLUGIN_MANIFEST_FILE)
            })
        });
        let Some(entrypoint) = entrypoint else {
            continue;
        };
        loaded
            .config
            .plugins
            .entry(manifest.plugin.id.to_string())
            .or_insert_with(|| entrypoint.to_string_lossy().into_owned());
    }
    crate::language::finalize_language_configuration_with_packages(
        &mut loaded,
        &config_dir,
        &packages,
    )?;
    for plugin in loaded.config.missing_plugins(&config_dir) {
        loaded.config.plugins.remove(&plugin);
        loaded.add_runtime_diagnostic(
            "CFG301",
            ConfigDiagnosticSeverity::Error,
            &["plugins".to_string(), plugin],
            "configured plugin could not be found",
            "quarantined the affected plugin",
        );
    }

    let entries = loaded
        .config
        .plugins
        .values()
        .map(|v| Config::resolve_plugin_path(v))
        .filter(|s| !assets::is_bundled_plugin_specifier(s) && !s.ends_with(".lua"))
        .collect::<Vec<_>>();
    for server in loaded.config.lsp.servers.values_mut() {
        if let Some(options) = server
            .initialization_options
            .as_mut()
            .filter(|v| v["useLanguageHost"] == true)
        {
            options["legacyEntries"] = serde_json::json!(entries);
        }
    }

    let theme = match crate::theme::load(&loaded.config.theme, &config_dir) {
        Ok(theme) => theme,
        Err(error) => {
            loaded.add_runtime_diagnostic(
                "CFG302",
                ConfigDiagnosticSeverity::Error,
                &["theme".to_string()],
                format!("configured theme could not be loaded: {error}"),
                "used the embedded default theme",
            );
            loaded.config.theme = "red.json".to_string();
            let contents = assets::bundled_theme("red.json")
                .ok_or_else(|| anyhow::anyhow!("embedded default theme is missing"))?;
            parse_vscode_theme_contents(contents)
                .map_err(|error| anyhow::anyhow!("embedded default theme is invalid: {error}"))?
        }
    };

    let logger = match loaded.config.log_file.clone() {
        Some(configured_path) => {
            match resolve_log_path(&config_dir, &configured_path).and_then(|path| {
                Logger::try_new(&path)
                    .map(|logger| (path, logger))
                    .map_err(anyhow::Error::from)
            }) {
                Ok((path, logger)) => {
                    loaded.config.log_file = Some(path.to_string_lossy().into_owned());
                    Some(logger)
                }
                Err(error) => {
                    loaded.add_runtime_diagnostic(
                        "CFG303",
                        ConfigDiagnosticSeverity::Error,
                        &["log_file".to_string()],
                        format!("configured log file could not be opened: {error}"),
                        "disabled logging",
                    );
                    loaded.config.log_file = None;
                    None
                }
            }
        }
        None => None,
    };

    if loaded.recovery == ConfigRecovery::WholeFileFallback {
        loaded.config.disable_ai = true;
        loaded.config.plugins.clear();
        loaded.config.plugin_permissions.clear();
        loaded.config.lsp.enabled = false;
        loaded.config.lsp.servers.clear();
        loaded.config.log_file = None;
    }

    Ok((loaded, theme, logger))
}

fn apply_plugin_default_keymaps(
    keys: &mut Keys,
    keymaps: &std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
) {
    for (mode, bindings) in keymaps {
        let target = match mode.as_str() {
            "normal" => &mut keys.normal,
            "insert" => &mut keys.insert,
            "command" => &mut keys.command,
            "visual" => &mut keys.visual,
            "visual_line" => &mut keys.visual_line,
            "visual_block" => &mut keys.visual_block,
            _ => continue,
        };
        for (sequence, command) in bindings {
            let sequence = sequence
                .split_whitespace()
                .map(|key| if key == "Space" { " " } else { key })
                .collect::<Vec<_>>();
            insert_plugin_default_binding(target, &sequence, command);
        }
    }
}

fn insert_plugin_default_binding(
    bindings: &mut std::collections::HashMap<String, KeyAction>,
    sequence: &[&str],
    command: &str,
) {
    let Some((key, remainder)) = sequence.split_first() else {
        return;
    };
    if remainder.is_empty() {
        bindings
            .entry((*key).to_string())
            .or_insert_with(|| KeyAction::Single(Action::PluginCommand(command.to_string())));
        return;
    }
    match bindings.entry((*key).to_string()) {
        std::collections::hash_map::Entry::Vacant(entry) => {
            let mut nested = std::collections::HashMap::new();
            insert_plugin_default_binding(&mut nested, remainder, command);
            entry.insert(KeyAction::Nested(nested));
        }
        std::collections::hash_map::Entry::Occupied(mut entry) => {
            if let KeyAction::Nested(nested) = entry.get_mut() {
                insert_plugin_default_binding(nested, remainder, command);
            }
        }
    }
}

fn resolve_log_path(config_dir: &Path, configured_path: &str) -> anyhow::Result<PathBuf> {
    let path = expand_user_path(configured_path)?;
    if path.is_absolute() {
        Ok(path)
    } else {
        Ok(config_dir.join(path))
    }
}

async fn load_startup_buffers(files: &[String]) -> anyhow::Result<Vec<Buffer>> {
    crate::buffer::load_startup_buffers(files).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn session_root_resolves_a_symlinked_config_directory() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("config-target");
        fs::create_dir(&target).unwrap();
        let link = directory.path().join("red");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        assert_eq!(
            session_root(&link),
            target.canonicalize().unwrap().join("sessions")
        );
    }

    #[test]
    fn plugin_default_keymaps_install_shared_leader_siblings() {
        let mut keys = Keys::default();
        let keymaps = std::collections::BTreeMap::from([(
            "normal".to_string(),
            std::collections::BTreeMap::from([
                ("Space R g".to_string(), "Replay".to_string()),
                ("Space R n".to_string(), "ReplayNext".to_string()),
            ]),
        )]);

        apply_plugin_default_keymaps(&mut keys, &keymaps);

        let Some(KeyAction::Nested(space)) = keys.normal.get(" ") else {
            panic!("expected Space to become a leader");
        };
        let Some(KeyAction::Nested(replay)) = space.get("R") else {
            panic!("expected Space R to become the Replay leader");
        };
        assert_eq!(
            replay.get("g"),
            Some(&KeyAction::Single(Action::PluginCommand(
                "Replay".to_string()
            )))
        );
        assert_eq!(
            replay.get("n"),
            Some(&KeyAction::Single(Action::PluginCommand(
                "ReplayNext".to_string()
            )))
        );
    }

    #[tokio::test]
    async fn startup_opens_missing_file_without_creating_it_until_save() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("new.rs");
        let file = path.to_string_lossy().into_owned();

        let mut buffers = load_startup_buffers(std::slice::from_ref(&file))
            .await
            .unwrap();

        assert_eq!(buffers.len(), 1);
        assert_eq!(buffers[0].file.as_deref(), Some(file.as_str()));
        assert_eq!(buffers[0].contents(), "\n");
        assert!(!buffers[0].is_dirty());
        assert!(!path.exists());

        buffers[0].save().unwrap();

        assert_eq!(fs::read_to_string(path).unwrap(), "\n");
        assert!(!buffers[0].is_dirty());
    }

    #[tokio::test]
    async fn startup_opens_existing_and_missing_files_in_argument_order() {
        let directory = tempfile::tempdir().unwrap();
        let existing_path = directory.path().join("existing.rs");
        let missing_path = directory.path().join("new.rs");
        fs::write(&existing_path, "fn main() {}\n").unwrap();
        let existing = existing_path.to_string_lossy().into_owned();
        let missing = missing_path.to_string_lossy().into_owned();

        let buffers = load_startup_buffers(&[existing.clone(), missing.clone()])
            .await
            .unwrap();

        assert_eq!(buffers.len(), 2);
        assert_eq!(buffers[0].file.as_deref(), Some(existing.as_str()));
        assert_eq!(buffers[0].contents(), "fn main() {}\n");
        assert_eq!(buffers[1].file.as_deref(), Some(missing.as_str()));
        assert_eq!(buffers[1].contents(), "\n");
        assert!(!missing_path.exists());
    }

    #[tokio::test]
    async fn startup_collapses_relative_and_absolute_aliases() {
        let cwd = std::env::current_dir().unwrap();
        let directory = tempfile::Builder::new()
            .prefix("red-startup-alias-")
            .tempdir_in(&cwd)
            .unwrap();
        let absolute = directory.path().join("main.c");
        fs::write(&absolute, "int main(void) { return 0; }\n").unwrap();
        let relative = absolute
            .strip_prefix(&cwd)
            .unwrap()
            .to_string_lossy()
            .into_owned();

        let buffers = load_startup_buffers(&[absolute.to_string_lossy().into_owned(), relative])
            .await
            .unwrap();

        assert_eq!(buffers.len(), 1);
        assert_eq!(buffers[0].file.as_deref(), absolute.to_str());
    }

    #[tokio::test]
    async fn startup_opens_missing_parent_but_reports_error_on_save() {
        let directory = tempfile::tempdir().unwrap();
        let parent = directory.path().join("missing");
        let path = parent.join("new.rs");
        let file = path.to_string_lossy().into_owned();

        let mut buffers = load_startup_buffers(std::slice::from_ref(&file))
            .await
            .unwrap();

        let error = buffers[0].save().unwrap_err();

        assert_eq!(
            error
                .downcast_ref::<std::io::Error>()
                .map(|error| error.kind()),
            Some(std::io::ErrorKind::NotFound)
        );
        assert!(!parent.exists());
        assert!(!path.exists());
        assert_eq!(buffers[0].file.as_deref(), Some(file.as_str()));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn startup_rejects_broken_symlinks() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("broken.rs");
        std::os::unix::fs::symlink(directory.path().join("missing.rs"), &path).unwrap();
        let file = path.to_string_lossy().into_owned();

        let error = load_startup_buffers(std::slice::from_ref(&file))
            .await
            .unwrap_err();

        assert!(error.to_string().contains("not found"));
        assert!(fs::symlink_metadata(path).unwrap().file_type().is_symlink());
    }

    #[test]
    fn runtime_config_falls_back_for_missing_theme_and_invalid_log_path() {
        let directory = tempfile::tempdir().unwrap();
        let config_path = directory.path().join("config.toml");
        let contents = format!(
            "theme = \"missing-theme.json\"\nlog_file = {:?}\n",
            directory.path()
        );
        let loaded = Config::load_user_toml(&contents, &config_path, &[]).unwrap();

        let (loaded, _, logger) = finalize_runtime_config(loaded).unwrap();

        assert_eq!(loaded.config.theme, "red.json");
        assert!(loaded.config.log_file.is_none());
        assert!(logger.is_none());
        assert!(loaded
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "CFG302"));
        assert!(loaded
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "CFG303"));
    }

    #[test]
    fn relative_log_paths_resolve_from_the_config_directory() {
        let config_dir = Path::new("config-root");

        assert_eq!(
            resolve_log_path(config_dir, "logs/red.log").unwrap(),
            config_dir.join("logs").join("red.log")
        );
    }

    #[test]
    fn absolute_log_paths_are_preserved() {
        let absolute = std::env::current_dir().unwrap().join("red.log");

        assert_eq!(
            resolve_log_path(Path::new("ignored"), &absolute.to_string_lossy()).unwrap(),
            absolute
        );
    }
}
