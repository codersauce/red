//! Assembly and validation of configured and packaged language definitions.

use anyhow::Result;
use std::path::Path;

pub use crate::grammar::{host_target, GrammarTrustStore};
use crate::{
    config::{Config, ConfigDiagnosticSeverity, LoadedConfig},
    highlighter::LanguageRegistry,
    plugin::package::{ActivePackage, PluginPackageManager, PluginPackageManifest},
};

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
        config.languages.insert(id.clone(), definition);
    }
}

/// Loads enabled package languages, quarantines invalid definitions, and expands LSP settings.
pub fn finalize_language_configuration(loaded: &mut LoadedConfig, config_dir: &Path) -> Result<()> {
    let packages = PluginPackageManager::new(config_dir).active_packages()?;
    finalize_language_configuration_with_packages(loaded, config_dir, &packages)
}

/// Applies the same package snapshot used to select runtime entrypoints and keymaps.
pub fn finalize_language_configuration_with_packages(
    loaded: &mut LoadedConfig,
    config_dir: &Path,
    packages: &[ActivePackage],
) -> Result<()> {
    let explicit_servers = loaded.explicit_language_server_names();
    let explicit_comments = loaded.explicit_comment_language_names();
    for package in packages {
        merge_package_languages(&mut loaded.config, &package.manifest, &package.root);
    }

    let mut accepted = std::collections::HashMap::new();
    let mut registry = LanguageRegistry::bundled();
    let mut language_ids = loaded.config.languages.keys().cloned().collect::<Vec<_>>();
    language_ids.sort_unstable();
    for id in language_ids {
        let Some(definition) = loaded.config.languages.get(&id).cloned() else {
            continue;
        };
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
            loaded.add_runtime_diagnostic(
                "CFG401",
                ConfigDiagnosticSeverity::Error,
                &["languages".to_string(), id.clone()],
                format!("language definition could not be loaded: {error:#}"),
                "quarantined only the affected language",
            );
            continue;
        }
        accepted.insert(id, definition);
    }
    loaded.config.languages = accepted;
    loaded
        .config
        .apply_language_definitions(&explicit_servers, &explicit_comments)
}

#[cfg(test)]
mod tests {
    use super::*;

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
