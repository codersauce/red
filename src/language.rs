//! Assembly and validation of configured and packaged language definitions.

pub(crate) mod detection;

use anyhow::Result;
use std::path::Path;

pub use crate::grammar::{host_target, GrammarTrustStore};
use crate::{
    config::{Config, ConfigDiagnosticSeverity, LoadedConfig, BLOOD_EXTENSIONS, PYTHON_EXTENSIONS},
    highlighter::LanguageRegistry,
    lsp::config::document,
    plugin::package::{ActivePackage, PluginPackageManager, PluginPackageManifest},
};

/// Built-in servers that Red attaches only when their command is installed.
const OPTIONAL_SERVERS: [(&str, &[&str]); 2] =
    [("python", PYTHON_EXTENSIONS), ("blood", BLOOD_EXTENSIONS)];

/// Use the same assembly path for initial startup, language reload and the CLI.
pub fn registry(config: &Config, config_dir: &Path) -> Result<LanguageRegistry> {
    let detector = detection::detector(&config.filetypes).map_err(anyhow::Error::msg)?;
    let mut registry = LanguageRegistry::with_detector(detector);
    let mut entries = config.languages.iter().collect::<Vec<_>>();
    entries.sort_unstable_by_key(|(id, _)| (!config.package_language_ids.contains(*id), *id));
    for (id, definition) in entries {
        registry.install(
            id,
            definition,
            config_dir,
            !config.package_language_ids.contains(id),
        )?;
    }
    Ok(registry)
}

/// Merges one enabled package's languages without replacing explicit user definitions.
pub fn merge_package_languages(
    config: &mut Config,
    manifest: &PluginPackageManifest,
    package_root: &Path,
) {
    for (id, definition) in &manifest.languages {
        let user = config.languages.get(id);
        if user.is_some_and(|user| {
            let mut other = user.clone();
            other.indentation = Default::default();
            other != Default::default() || user.indentation == Default::default()
        }) {
            continue;
        }
        let mut definition = definition.clone();
        if let Some(user) = user {
            definition.indentation = definition.indentation.overlay(&user.indentation);
        }
        let grammar_path = manifest.grammar_path(package_root, id, &definition);
        if let Some(grammar) = definition.grammar.as_mut() {
            grammar.path = grammar_path;
            grammar.targets.clear();
            // A package cannot approve executable code on the user's behalf.
            grammar.trusted = false;
            for path in &mut grammar.highlights {
                *path = package_root.join(&*path);
            }
            for path in &mut grammar.textobjects {
                *path = package_root.join(&*path);
            }
            for path in &mut grammar.indents {
                *path = package_root.join(&*path);
            }
            if let Some(path) = grammar.injections.as_mut() {
                *path = package_root.join(&*path);
            }
        }
        config.package_language_ids.insert(id.clone());
        config.languages.insert(id.clone(), definition);
    }
}

/// Loads enabled package languages, quarantines invalid definitions, and expands LSP settings.
pub fn finalize_language_configuration(loaded: &mut LoadedConfig, config_dir: &Path) -> Result<()> {
    let packages = active_packages(loaded, config_dir);
    finalize_language_configuration_with_packages(loaded, config_dir, &packages)
}

/// Returns the usable packages and reports the others. Red has to work without them.
pub(crate) fn active_packages(loaded: &mut LoadedConfig, config_dir: &Path) -> Vec<ActivePackage> {
    let mut report = |path: &[String], error: &anyhow::Error, fallback: &str| {
        loaded.add_runtime_diagnostic(
            "CFG304",
            ConfigDiagnosticSeverity::Error,
            path,
            format!("{error:#}"),
            fallback,
        );
    };
    match PluginPackageManager::new(config_dir).active_and_damaged_packages() {
        Ok((packages, damaged)) => {
            for package in damaged {
                report(
                    &["plugins".to_string(), package.name],
                    &package.error,
                    "started without this plugin package; install it again or remove it",
                );
            }
            packages
        }
        Err(error) => {
            report(
                &["plugins".to_string()],
                &error,
                "started without plugin packages",
            );
            Vec::new()
        }
    }
}

/// Applies the same package snapshot used to select runtime entrypoints and keymaps.
pub fn finalize_language_configuration_with_packages(
    loaded: &mut LoadedConfig,
    config_dir: &Path,
    packages: &[ActivePackage],
) -> Result<()> {
    let explicit_servers = loaded.explicit_language_server_names();
    let explicit_comments = loaded.explicit_comment_language_names();
    if let Err(message) = crate::language::detection::detector(&loaded.config.filetypes) {
        loaded.add_runtime_diagnostic(
            "CFG401",
            ConfigDiagnosticSeverity::Error,
            &["filetypes".to_string()],
            message,
            "kept built-in filetype detection",
        );
        loaded.config.filetypes = Default::default();
    }
    for package in packages {
        merge_package_languages(&mut loaded.config, &package.manifest, &package.root);
    }

    let mut accepted = std::collections::HashMap::new();
    let mut registry = LanguageRegistry::bundled();
    let mut language_ids = loaded.config.languages.keys().cloned().collect::<Vec<_>>();
    language_ids.sort_unstable();
    for id in language_ids {
        let Some(mut definition) = loaded.config.languages.get(&id).cloned() else {
            continue;
        };
        // A language-local server override inherits the bundled file selectors.
        if let Some((_, extensions)) = OPTIONAL_SERVERS.iter().find(|(name, _)| *name == id) {
            if definition.lsp.is_some()
                && definition.extensions.is_empty()
                && definition.filenames.is_empty()
            {
                definition.extensions = extensions.iter().map(ToString::to_string).collect();
            }
        }
        let semantic_error = definition
            .comment
            .as_ref()
            .filter(|comment| comment.matches("%s").count() != 1)
            .map(|_| "comment must contain exactly one `%s` placeholder")
            .or_else(|| {
                definition
                    .indent_width
                    .filter(|width| *width == 0)
                    .map(|_| "indent_width must be positive")
            })
            .or_else(|| {
                definition.lsp.as_ref().and_then(|lsp| {
                    if lsp
                        .command
                        .as_ref()
                        .is_some_and(|command| command.trim().is_empty())
                    {
                        return Some("LSP command must not be empty");
                    }
                    let server = lsp.server.as_deref().unwrap_or(&id);
                    (lsp.command.is_none() && !loaded.config.lsp.servers.contains_key(server))
                        .then_some("LSP references an unknown server")
                })
            });
        if let Some(error) = semantic_error {
            loaded.add_runtime_diagnostic(
                "CFG401",
                ConfigDiagnosticSeverity::Error,
                &["languages".to_string(), id.clone()],
                error,
                "quarantined only the affected language",
            );
            continue;
        }

        if let Err(error) = registry.insert_configured(&id, &definition, config_dir) {
            let details = format!("{error:#}");
            let mut message = if details.contains("different Team IDs")
                || details.contains("library load disallowed by system policy")
            {
                "macOS rejected the grammar signature. Check the app and grammar signing identities.".to_string()
            } else {
                error.to_string()
            };
            if loaded.config.package_language_ids.contains(&id) {
                if let Some(package) = packages
                    .iter()
                    .find(|p| p.manifest.languages.contains_key(&id))
                {
                    message.push_str(&format!("\nPlugin: {}", package.manifest.plugin.id));
                }
            }
            if let Some(path) = definition.grammar.as_ref().and_then(|g| g.path.as_ref()) {
                message.push_str(&format!("\nGrammar: {}", path.display()));
            }
            if !message.starts_with(&details) {
                message.push_str(&format!("\n\nDetails: {details}"));
            }
            loaded.add_runtime_diagnostic(
                "CFG401",
                ConfigDiagnosticSeverity::Error,
                &["languages".to_string(), id.clone()],
                message,
                format!("skipped the {id} language definition"),
            );
            continue;
        }
        accepted.insert(id, definition);
    }
    loaded.config.languages = accepted;
    loaded
        .config
        .apply_language_definitions(&explicit_servers, &explicit_comments)?;
    crate::language_tools::apply(&mut loaded.config, config_dir, packages, &explicit_servers);
    for (id, extensions) in OPTIONAL_SERVERS {
        if explicit_servers.contains(id) {
            // A command-only override inherits the bundled file selectors.
            if let Some(server) = loaded
                .config
                .lsp
                .servers
                .get_mut(id)
                .filter(|server| server.documents().is_empty())
            {
                server.documents.push(document(id, extensions));
            }
        } else {
            resolve_optional_server(&mut loaded.config, id);
        }
    }
    Ok(())
}

/// Only the bundled route is optional. Keep explicit commands intact so users
/// can diagnose a missing custom server, and don't attach two servers.
fn resolve_optional_server(config: &mut Config, id: &str) {
    if config.languages.iter().any(|(language_id, language)| {
        language.lsp.as_ref().is_some_and(|lsp| {
            lsp.command.is_some() && lsp.server.as_deref().unwrap_or(language_id) == id
        })
    }) {
        return;
    }
    let servers = &mut config.lsp.servers;
    let Some(mut bundled) = servers.remove(id) else {
        return;
    };
    if servers
        .values()
        .any(|server| server.documents().iter().any(|doc| doc.language_id == id))
    {
        return;
    }
    if let Some(path) = crate::utils::find_executable(&bundled.command) {
        bundled.command = path.to_string_lossy().into_owned();
        servers.insert(id.into(), bundled);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{lsp::LspManager, plugin::package::PluginInstallSource};

    #[test]
    fn only_an_available_pyright_is_attached_to_bundled_python_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        let executable = std::env::current_exe().unwrap();
        for (command, available) in [
            (directory.path().join("missing-pyright"), false),
            (executable, true),
        ] {
            let mut loaded = Config::load_user_toml("", &path, &[]).unwrap();
            // Exercise lookup without depending on or changing the test runner's PATH.
            loaded.config.lsp.servers.get_mut("python").unwrap().command =
                command.to_str().unwrap().into();
            finalize_language_configuration(&mut loaded, directory.path()).unwrap();
            assert!(loaded.is_clean());
            assert!(!loaded.config.languages.contains_key("python"));
            let manager = LspManager::new(loaded.config.lsp);
            for file in ["main.py", "gui.pyw", "types.pyi"] {
                let route = manager.resolve_document(file);
                assert_eq!(route.is_some(), available);
                if let Some(route) = route {
                    assert_eq!(route.server_name, "python");
                    assert_eq!(route.language_id, "python");
                }
            }
        }
    }

    #[test]
    fn explicit_python_servers_take_precedence_over_pyright() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        for (source, expected) in [
            ("[lsp.servers.python]\ncommand = 'custom'", "python"),
            ("[lsp.servers.python]\ncommand = 'custom'\nlanguage_id = 'python'\nfile_extensions = ['pyi']", "python"),
            ("[languages.python.lsp]\ncommand = 'custom'", "python"),
            ("[lsp.servers.alt]\ncommand = 'custom'\n[languages.python.lsp]\nserver = 'alt'", "alt"),
            ("[lsp.servers.alt]\ncommand = 'custom'\nlanguage_id = 'python'\nfile_extensions = ['pyi']", "alt"),
        ] {
            let mut loaded = Config::load_user_toml(source, &path, &[]).unwrap();
            if expected == "alt" {
                loaded.config.lsp.servers.get_mut("python").unwrap().command =
                    std::env::current_exe().unwrap().to_str().unwrap().into();
            }
            finalize_language_configuration(&mut loaded, directory.path()).unwrap();
            assert!(loaded.is_clean(), "{source}");
            assert_eq!(loaded.config.lsp.servers[expected].command, "custom");
            let manager = LspManager::new(loaded.config.lsp);
            let routes = manager.resolve_documents("types.pyi");
            assert_eq!(routes.len(), 1, "{source}");
            assert_eq!(routes[0].server_name, expected);
        }
    }

    #[test]
    fn blood_works_without_setup_and_attaches_only_an_available_server() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        for (command, available) in [
            (directory.path().join("missing-blood"), false),
            (std::env::current_exe().unwrap(), true),
        ] {
            let mut loaded = Config::load_user_toml("", &path, &[]).unwrap();
            loaded.config.lsp.servers.get_mut("blood").unwrap().command =
                command.to_str().unwrap().into();
            finalize_language_configuration(&mut loaded, directory.path()).unwrap();
            assert!(loaded.is_clean());
            assert_eq!(loaded.config.commenting.languages["blood"], "// %s");
            let routes = LspManager::new(loaded.config.lsp).resolve_documents("main.blood");
            assert_eq!(routes.len(), usize::from(available));
        }

        let mut loaded =
            Config::load_user_toml("[languages.blood.lsp]\ncommand = 'custom'", &path, &[])
                .unwrap();
        finalize_language_configuration(&mut loaded, directory.path()).unwrap();
        assert!(loaded.is_clean());
        let routes = LspManager::new(loaded.config.lsp).resolve_documents("package.blood");
        assert_eq!(routes.len(), 1);
    }

    #[test]
    fn an_installed_blood_pack_replaces_the_built_in_grammar() {
        let directory = tempfile::tempdir().unwrap();
        let manifest: PluginPackageManifest = toml::from_str(
            r#"
[plugin]
id = "blood-language"
name = "Blood language support"
version = "9.0.0"
red_api = "*"
[languages.blood]
extensions = ["blood"]
[languages.blood.grammar]
builtin = "rust"
[languages.blood.lsp]
command = "pack-blood"
"#,
        )
        .unwrap();
        let mut loaded =
            Config::load_user_toml("", &directory.path().join("config.toml"), &[]).unwrap();
        let package = ActivePackage {
            root: directory.path().into(),
            manifest,
            source: PluginInstallSource::Path {
                path: directory.path().into(),
            },
        };
        finalize_language_configuration_with_packages(&mut loaded, directory.path(), &[package])
            .unwrap();
        assert!(loaded.is_clean(), "{:?}", loaded.diagnostics);
        assert_eq!(loaded.config.lsp.servers["blood"].command, "pack-blood");
        let registry = registry(&loaded.config, directory.path()).unwrap();
        let (pack, _) = registry.indentation_language("blood").unwrap();
        let (rust, _) = LanguageRegistry::bundled()
            .indentation_language("rust")
            .unwrap();
        assert_eq!(pack, rust);
    }

    #[test]
    fn tab_options_override_package_indentation_without_replacing_the_language() {
        let manifest: PluginPackageManifest = toml::from_str(
            r#"
[plugin]
id = "go"
name = "Go"
version = "1.0.0"
red_api = "*"

[languages.go]
extensions = ["go"]
tabstop = 8
expandtab = false

[languages.go.grammar]
builtin = "rust"

[languages.go.lsp]
command = "gopls"
"#,
        )
        .unwrap();
        let mut config = Config::default();
        config
            .languages
            .insert("go".into(), toml::from_str("shiftwidth = 2").unwrap());

        merge_package_languages(&mut config, &manifest, Path::new("."));

        let go = &config.languages["go"];
        assert_eq!(go.extensions, ["go"]);
        assert_eq!(go.lsp.as_ref().unwrap().command.as_deref(), Some("gopls"));
        assert_eq!(
            go.grammar.as_ref().unwrap().builtin.as_deref(),
            Some("rust")
        );
        assert_eq!(go.indentation.tabstop, Some(8));
        assert_eq!(go.indentation.shiftwidth, Some(2));
        assert_eq!(go.indentation.expandtab, Some(false));
    }

    #[test]
    fn empty_language_lsp_commands_are_quarantined_without_rejecting_valid_languages() {
        for command in ["", "   "] {
            let directory = tempfile::tempdir().unwrap();
            let source = format!(
                r#"
[languages.valid]
extensions = ["valid"]

[languages.invalid]
extensions = ["invalid"]

[languages.invalid.lsp]
command = "{command}"
"#
            );
            let mut loaded =
                Config::load_user_toml(&source, &directory.path().join("config.toml"), &[])
                    .unwrap();

            finalize_language_configuration(&mut loaded, directory.path()).unwrap();

            assert!(loaded.config.languages.contains_key("valid"));
            assert!(!loaded.config.languages.contains_key("invalid"));
            assert!(loaded.diagnostics.iter().any(|diagnostic| {
                diagnostic.path == "languages.invalid"
                    && diagnostic.message.contains("LSP command must not be empty")
            }));
        }
    }

    #[test]
    fn invalid_language_does_not_remove_previously_or_subsequently_accepted_languages() {
        let directory = tempfile::tempdir().unwrap();
        let source = r#"
[languages.first]
extensions = ["first"]

[languages.first.grammar]
builtin = "rust"

[languages.invalid.grammar]
builtin = "missing"

[languages.last]
extensions = ["last"]

[languages.last.grammar]
builtin = "rust"
"#;
        let mut loaded =
            Config::load_user_toml(source, &directory.path().join("config.toml"), &[]).unwrap();

        finalize_language_configuration(&mut loaded, directory.path()).unwrap();

        assert!(loaded.config.languages.contains_key("first"));
        assert!(loaded.config.languages.contains_key("last"));
        assert!(!loaded.config.languages.contains_key("invalid"));
        assert!(loaded.diagnostics.iter().any(|diagnostic| {
            diagnostic.path == "languages.invalid"
                && diagnostic.message.contains("unknown bundled grammar")
        }));
    }
}
