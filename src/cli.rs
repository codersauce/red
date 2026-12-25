//! Command-line contract for interactive, utility, recovery, and detach modes.
//!
//! Clap enforces syntactic conflicts while [`Args::validate_utility_args`] handles
//! constraints that depend on positional files. Hidden flags are internal process
//! boundaries rather than supported interactive workflows, so callers should prefer the
//! public modes documented by the CLI.

use std::path::PathBuf;

use std::io::Write;

use clap::{Args as ClapArgs, CommandFactory, Parser, Subcommand, ValueEnum};
use clap_complete::{generate, Shell};

#[derive(Debug, Parser)]
#[command(version)]
pub struct Args {
    /// Non-interactive Red utilities.
    #[command(subcommand)]
    pub command: Option<RootCommand>,

    /// Root path
    #[clap(short, long)]
    pub root: Option<String>,

    /// Override one configuration value. Repeat the flag to set several.
    ///
    /// `key` is a dotted path into the configuration. `value` is parsed as
    /// TOML; if that fails, it is used as a plain string, so quotes are
    /// optional for ordinary text. Later flags win. `--config-override` is
    /// the same flag and still accepts a TOML document.
    ///
    /// Precedence is embedded defaults, then config.toml, then these flags.
    /// Red does not load configuration from an environment variable.
    ///
    /// Examples:
    ///   -c theme=onedark.json
    ///   -c languages.rust.indent_width=2
    ///   -c 'markdown_conceal=false'
    ///   -c 'disabled_plugins=["indent_guides"]'
    ///   -c 'search={ignorecase=true, smartcase=true}'
    #[clap(
        short = 'c',
        long = "config",
        visible_alias = "config-override",
        value_name = "key=value",
        verbatim_doc_comment
    )]
    pub config_overrides: Vec<String>,

    /// Print the merged configuration after defaults, config.toml, and `-c` overrides, then exit.
    #[clap(long = "print-config")]
    pub print_config: bool,

    /// List runtime files from user config, $RED_RUNTIME, and embedded assets.
    #[clap(long = "runtime-files")]
    pub runtime_files: bool,

    /// Validate the embedded runtime and assets, then exit.
    #[clap(long = "self-check", hide = true)]
    pub self_check: bool,

    /// Validate the effective user configuration and exit.
    #[clap(long = "check-config")]
    pub check_config: bool,

    /// Report the selected Agent provider's prerequisites without installing anything.
    #[clap(long = "agent-check")]
    pub agent_check: bool,

    /// Exit non-zero when the provider prerequisite check is not agent-edit ready.
    #[clap(long, requires = "agent_check")]
    pub strict: bool,

    /// Restore the latest core-owned crash-safe session snapshot.
    #[clap(long, conflicts_with_all = ["files", "root"])]
    pub resume: bool,

    /// Skip Husk semantic compatibility checks (unsupported development mode).
    #[clap(long = "no-typecheck")]
    pub no_typecheck: bool,

    /// Start a detachable editor owner and attach this terminal.
    #[clap(
        long,
        value_name = "SESSION",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "default",
        conflicts_with_all = ["attach", "stop", "core_session", "resume"]
    )]
    pub detach: Option<String>,

    /// Attach this terminal to an existing local editor session.
    #[clap(long, value_name = "SESSION", conflicts_with_all = ["files", "root", "stop", "core_session", "resume"])]
    pub attach: Option<String>,

    /// Stop an existing local editor session.
    #[clap(long, value_name = "SESSION", conflicts_with_all = ["files", "root", "attach", "core_session", "resume"])]
    pub stop: Option<String>,

    /// Internal detached-core process entrypoint.
    #[clap(long, value_name = "SESSION", hide = true, conflicts_with_all = ["attach", "stop", "detach", "resume"])]
    pub core_session: Option<String>,

    /// Replace an editor target with RED_PROCESS_EDITOR_CONTENT and exit.
    #[clap(long = "process-editor-replace", hide = true)]
    pub process_editor_replace: bool,

    /// Copy a bundled/runtime asset into the user config directory for editing.
    /// Accepts `plugins/name.lua`, `themes/name.json`, or a bare plugin/theme file name.
    #[clap(long = "eject", value_name = "ASSET", conflicts_with = "eject_force")]
    pub eject: Option<String>,

    /// Copy a bundled/runtime asset into the user config directory, overwriting an existing user file.
    /// Accepts `plugins/name.lua`, `themes/name.json`, or a bare plugin/theme file name.
    #[clap(long = "eject-force", value_name = "ASSET")]
    pub eject_force: Option<String>,

    /// Files to edit
    pub files: Vec<String>,
}

#[derive(Debug, Subcommand)]
pub enum RootCommand {
    /// Check for or install the latest stable Red release.
    Update(UpdateArgs),
    /// Diagnose clipboard transport without reading or changing clipboard contents.
    Clipboard(ClipboardArgs),
    /// Inspect how this terminal reports composer keyboard shortcuts.
    Keys(KeyboardArgs),
    /// Install and manage external plugin packages.
    Plugin(PluginArgs),
    /// Inspect and approve explicitly configured native language grammars.
    Language(LanguageArgs),
    /// Print a shell completion script.
    Completions(CompletionArgs),
}

/// Shell selected by `red completions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CompletionShell {
    Bash,
    Zsh,
    Fish,
    Powershell,
    Elvish,
}

#[derive(Debug, ClapArgs)]
pub struct CompletionArgs {
    /// Shell that should complete the `red` command.
    pub shell: CompletionShell,
}

impl CompletionShell {
    fn complete_shell(self) -> Shell {
        match self {
            Self::Bash => Shell::Bash,
            Self::Zsh => Shell::Zsh,
            Self::Fish => Shell::Fish,
            Self::Powershell => Shell::PowerShell,
            Self::Elvish => Shell::Elvish,
        }
    }
}

/// Writes the completion script for `shell` to `out`.
pub fn write_completions(shell: CompletionShell, out: &mut impl Write) -> std::io::Result<()> {
    let mut command = Args::command();
    let name = command.get_name().to_string();
    // The generator panics if it can't write, so it gets a buffer.
    let mut script = Vec::new();
    generate(shell.complete_shell(), &mut command, name, &mut script);
    match out.write_all(&script).and_then(|()| out.flush()) {
        // The reader has seen enough, as in `red completions bash | head`.
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        result => result,
    }
}

#[derive(Debug, ClapArgs)]
pub struct UpdateArgs {
    /// Report availability without downloading or installing the release.
    #[arg(long, conflicts_with = "auto")]
    pub check: bool,
    /// Install unattended when this installation is managed, otherwise only check.
    #[arg(long, hide = true)]
    pub auto: bool,
}

#[derive(Debug, ClapArgs)]
pub struct ClipboardArgs {
    /// Replace the destination clipboard with a harmless token for a manual paste check.
    #[arg(long)]
    pub test_copy: bool,
}

#[derive(Debug, ClapArgs)]
pub struct KeyboardArgs {
    /// Override automatic keyboard protocol selection for this diagnostic only.
    #[arg(long, value_enum, default_value_t)]
    pub protocol: crate::keyboard::KeyboardPreference,
    /// Exit after this many decoded key events.
    #[arg(long)]
    pub count: Option<usize>,
}

#[derive(Debug, ClapArgs)]
pub struct LanguageArgs {
    #[command(subcommand)]
    pub command: LanguageCommand,
}

#[derive(Debug, Subcommand)]
pub enum LanguageCommand {
    /// Explain the detected filetype and available highlighter without opening the editor.
    Detect(LanguageDetectArgs),
    /// Inspect optional language servers and formatters, or change a selected tool.
    Tools(LanguageToolsArgs),
    /// Approve the exact current bytes of a native grammar path or language id.
    Trust(LanguageTrustArgs),
    /// Revoke the current approval associated with a native grammar path or id.
    Untrust(LanguageTrustArgs),
    /// Check portable indentation fixtures using the effective language configuration.
    CheckIndent(LanguageIndentArgs),
}

#[derive(Debug, ClapArgs)]
#[command(group(clap::ArgGroup::new("change").args(["install", "update", "locate", "forget", "rollback"])))]
#[command(group(clap::ArgGroup::new("mutation").multiple(true).args(["install", "update", "locate", "forget", "rollback", "profile"])))]
pub struct LanguageToolsArgs {
    /// Language ID, for example k1.
    pub language: Option<String>,
    /// Use this file's project to inspect or save a project-specific selection.
    #[arg(long)]
    pub file: Option<PathBuf>,
    /// Select one kind of tool.
    #[arg(long, value_parser = ["lsp", "formatter"])]
    pub role: Option<String>,
    /// Print a JSON array of tool reports.
    #[arg(long)]
    pub json: bool,
    /// Choose an LSP profile and review its prerequisites.
    #[arg(long, requires = "language", conflicts_with_all = ["locate", "forget", "rollback"])]
    pub profile: Option<String>,
    /// Select an optional prerequisite or companion. Repeat for more than one.
    #[arg(long, requires = "profile", value_name = "ID")]
    pub optional: Vec<String>,
    /// Deselect all optional components of the chosen profile.
    #[arg(long, requires = "profile", conflicts_with = "optional")]
    pub no_optional: bool,
    /// Query the supplier for the latest stable release.
    #[arg(long, conflicts_with = "mutation")]
    pub check_updates: bool,
    /// Install an isolated copy of the version recommended by the pack.
    #[arg(long, requires = "language")]
    pub install: bool,
    /// Upgrade to the version recommended by the pack.
    #[arg(long, requires = "language")]
    pub update: bool,
    /// Select the newest compatible release offered by the pack.
    #[arg(long, requires = "change", conflicts_with_all = ["locate", "forget", "rollback"])]
    pub latest_compatible: bool,
    /// Use an existing executable, including one outside PATH.
    #[arg(long, value_name = "PATH", requires = "language")]
    pub locate: Option<PathBuf>,
    /// Remove the saved selection without deleting the executable.
    #[arg(long, requires = "language")]
    pub forget: bool,
    /// Restore the previous selection.
    #[arg(long, requires = "language")]
    pub rollback: bool,
    /// Authorize this tool change without prompting.
    #[arg(long, requires = "mutation")]
    pub yes: bool,
}

#[derive(Debug, ClapArgs)]
pub struct LanguageDetectArgs {
    /// Paths to inspect, or '-' for standard input.
    #[arg(required = true)]
    pub files: Vec<PathBuf>,
    /// Give standard input a filename, for example ghostty/config.
    #[arg(long)]
    pub name: Option<String>,
    /// Print one JSON object per document.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, ClapArgs)]
pub struct LanguageIndentArgs {
    /// JSON fixture file. Native grammars must already be explicitly trusted.
    pub fixtures: PathBuf,
}

#[derive(Debug, ClapArgs)]
pub struct LanguageTrustArgs {
    /// Configured language identifier or path to its native grammar shared library.
    pub language_or_path: String,
}

#[derive(Debug, ClapArgs)]
pub struct PluginArgs {
    #[command(subcommand)]
    pub command: PluginCommand,
}

#[derive(Debug, Subcommand)]
pub enum PluginCommand {
    #[command(flatten)]
    Author(crate::plugin::author::AuthorCommand),
    #[command(hide = true, name = "__worker")]
    Worker { input: PathBuf },
    /// Install a plugin from GitHub or a local development checkout.
    Install(PluginInstallArgs),
    /// List curated language packs available for this Red release.
    Catalog(PluginCatalogArgs),
    /// List installed external plugins.
    List,
    /// Update one plugin or every enabled plugin.
    Update(PluginUpdateArgs),
    /// Disable an installed plugin without deleting state.
    Disable(PluginIdArgs),
    /// Enable a disabled installed plugin.
    Enable(PluginIdArgs),
    /// Remove an installed plugin, preserving its data by default.
    Remove(PluginRemoveArgs),
}

#[derive(Debug, ClapArgs)]
pub struct PluginInstallArgs {
    /// GitHub repository in `owner/repository` form, optionally followed by `@tag`.
    #[arg(
        required_unless_present_any = ["path", "catalog"],
        conflicts_with_all = ["path", "catalog"]
    )]
    pub source: Option<String>,
    /// Install a package directory or a .hk script with a sibling manifest for development.
    #[arg(long, value_name = "PATH", conflicts_with = "catalog")]
    pub path: Option<PathBuf>,
    /// Install a curated language pack by its stable catalog id.
    #[arg(long, value_name = "ID", conflicts_with_all = ["source", "path"])]
    pub catalog: Option<String>,
    /// Override the official catalog URL for this catalog installation.
    #[arg(long, value_name = "URL", requires = "catalog")]
    pub catalog_url: Option<String>,
    /// Approve native grammars without asking. Packs from the official catalog are
    /// approved by default in an interactive terminal.
    #[arg(long)]
    pub trust_native_grammars: bool,
    /// Skip native grammar approval even in an interactive terminal.
    #[arg(long, conflicts_with = "trust_native_grammars")]
    pub no_trust_native_grammars: bool,
}

#[derive(Debug, ClapArgs)]
pub struct PluginCatalogArgs {
    /// Override the official catalog URL.
    #[arg(long, value_name = "URL")]
    pub catalog_url: Option<String>,
}

#[derive(Debug, ClapArgs)]
pub struct PluginUpdateArgs {
    /// Installed plugin identifier.
    #[arg(required_unless_present = "all", conflicts_with = "all")]
    pub id: Option<String>,
    /// Update every enabled external plugin.
    #[arg(long)]
    pub all: bool,
    /// Explicitly approve the updated bytes of package-provided native grammars.
    #[arg(long)]
    pub trust_native_grammars: bool,
    /// Skip native grammar approval even in an interactive terminal.
    #[arg(long, conflicts_with = "trust_native_grammars")]
    pub no_trust_native_grammars: bool,
}

#[derive(Debug, ClapArgs)]
pub struct PluginIdArgs {
    /// Installed plugin identifier.
    pub id: String,
}

#[derive(Debug, ClapArgs)]
pub struct PluginRemoveArgs {
    /// Installed plugin identifier.
    pub id: String,
    /// Also delete the plugin's namespaced saved data.
    #[arg(long)]
    pub purge: bool,
}

impl Args {
    pub fn utility_requested(&self) -> bool {
        self.command.is_some()
            || self.self_check
            || self.check_config
            || self.print_config
            || self.agent_check
            || self.runtime_files
            || self.eject.is_some()
            || self.eject_force.is_some()
            || self.process_editor_replace
    }

    pub fn validate_utility_args(&self) -> anyhow::Result<()> {
        if self.process_editor_replace {
            anyhow::ensure!(
                self.files.len() == 1,
                "process editor requires exactly one target file"
            );
        } else if self.utility_requested() && !self.files.is_empty() {
            anyhow::bail!("runtime utility flags cannot be used with files to edit");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::error::ErrorKind;

    #[test]
    fn parses_repeated_config_overrides() {
        let args = Args::try_parse_from([
            "red",
            "-c",
            r#"theme = "nightfox.json""#,
            "--config-override",
            r#"keys.normal."Ctrl-t" = { PluginCommand = "LspDocumentSymbols" }"#,
            "src/editor.rs",
        ])
        .unwrap();

        assert_eq!(args.config_overrides.len(), 2);
        assert_eq!(args.files, vec!["src/editor.rs"]);

        let args = Args::try_parse_from([
            "red",
            "--config",
            "theme=onedark.json",
            "-c",
            "languages.rust.indent_width=2",
            "--config-override",
            "scrolloff=4",
        ])
        .unwrap();
        assert_eq!(
            args.config_overrides,
            [
                "theme=onedark.json",
                "languages.rust.indent_width=2",
                "scrolloff=4",
            ]
        );
    }

    #[test]
    fn config_help_documents_key_value_overrides() {
        use clap::CommandFactory as _;

        let mut command = Args::command();
        let mut buffer = Vec::new();
        command.write_long_help(&mut buffer).unwrap();
        let help = String::from_utf8(buffer).unwrap();
        assert!(help.contains("--config"));
        assert!(help.contains("--config-override"));
        assert!(help.contains("theme=onedark.json"));
        assert!(help.contains("languages.rust.indent_width=2"));
        assert!(help.contains("disabled_plugins="));
        assert!(help.contains("--print-config"));
        assert!(help.contains("embedded defaults"));
    }

    #[test]
    fn parses_runtime_utility_flags() {
        let update = Args::try_parse_from(["red", "update", "--check"]).unwrap();
        assert!(matches!(
            update.command,
            Some(RootCommand::Update(UpdateArgs {
                check: true,
                auto: false
            }))
        ));
        let update_file = Args::try_parse_from(["red", "--", "update"]).unwrap();
        assert!(update_file.command.is_none());
        assert_eq!(update_file.files, ["update"]);

        let keys =
            Args::try_parse_from(["red", "keys", "--protocol", "legacy", "--count", "1"]).unwrap();
        assert!(keys.utility_requested());
        assert!(matches!(
            keys.command,
            Some(RootCommand::Keys(KeyboardArgs {
                protocol: crate::keyboard::KeyboardPreference::Legacy,
                count: Some(1)
            }))
        ));

        let args = Args::try_parse_from(["red", "--runtime-files"]).unwrap();
        assert!(args.runtime_files);
        assert!(args.utility_requested());

        let args = Args::try_parse_from(["red", "--self-check"]).unwrap();
        assert!(args.self_check);
        assert!(args.utility_requested());

        let args = Args::try_parse_from(["red", "--check-config"]).unwrap();
        assert!(args.check_config);
        assert!(args.utility_requested());

        let args = Args::try_parse_from(["red", "--agent-check"]).unwrap();
        assert!(args.agent_check);
        assert!(!args.strict);
        assert!(args.utility_requested());

        let args = Args::try_parse_from(["red", "--agent-check", "--strict"]).unwrap();
        assert!(args.agent_check);
        assert!(args.strict);
        assert!(args.utility_requested());

        let args = Args::try_parse_from(["red", "--resume"]).unwrap();
        assert!(args.resume);
        assert!(!args.utility_requested());

        let args = Args::try_parse_from(["red", "--no-typecheck"]).unwrap();
        assert!(args.no_typecheck);

        let args = Args::try_parse_from(["red", "--detach"]).unwrap();
        assert_eq!(args.detach.as_deref(), Some("default"));

        let args = Args::try_parse_from(["red", "--detach", "src/main.rs"]).unwrap();
        assert_eq!(args.detach.as_deref(), Some("default"));
        assert_eq!(args.files, ["src/main.rs"]);

        let args = Args::try_parse_from(["red", "--detach=work", "src/main.rs"]).unwrap();
        assert_eq!(args.detach.as_deref(), Some("work"));
        assert_eq!(args.files, ["src/main.rs"]);

        let args = Args::try_parse_from(["red", "--attach", "work"]).unwrap();
        assert_eq!(args.attach.as_deref(), Some("work"));

        let args = Args::try_parse_from(["red", "--eject", "plugins/fidget.lua"]).unwrap();
        assert_eq!(args.eject.as_deref(), Some("plugins/fidget.lua"));

        let args = Args::try_parse_from(["red", "--eject-force", "themes/mocha.json"]).unwrap();
        assert_eq!(args.eject_force.as_deref(), Some("themes/mocha.json"));

        let args = Args::try_parse_from(["red", "--process-editor-replace", "todo"]).unwrap();
        assert!(args.process_editor_replace);
        assert!(args.validate_utility_args().is_ok());

        let args =
            Args::try_parse_from(["red", "plugin", "install", "codersauce/replay@v1.2.3"]).unwrap();
        assert!(matches!(
            args.command,
            Some(RootCommand::Plugin(PluginArgs {
                command: PluginCommand::Install(PluginInstallArgs {
                    source: Some(_),
                    path: None,
                    ..
                }),
            }))
        ));

        let args =
            Args::try_parse_from(["red", "plugin", "install", "--path", "../replay"]).unwrap();
        assert!(matches!(
            args.command,
            Some(RootCommand::Plugin(PluginArgs {
                command: PluginCommand::Install(PluginInstallArgs {
                    source: None,
                    path: Some(_),
                    ..
                }),
            }))
        ));

        let args = Args::try_parse_from([
            "red",
            "plugin",
            "install",
            "--catalog",
            "go-language",
            "--trust-native-grammars",
        ])
        .unwrap();
        assert!(matches!(
            args.command,
            Some(RootCommand::Plugin(PluginArgs {
                command: PluginCommand::Install(PluginInstallArgs {
                    source: None,
                    path: None,
                    catalog: Some(_),
                    trust_native_grammars: true,
                    ..
                }),
            }))
        ));

        assert_eq!(
            Args::try_parse_from([
                "red",
                "plugin",
                "install",
                "codersauce/replay",
                "--catalog",
                "go-language",
            ])
            .unwrap_err()
            .kind(),
            ErrorKind::ArgumentConflict
        );

        let args = Args::try_parse_from(["red", "plugin", "update", "--all"]).unwrap();
        assert!(matches!(
            args.command,
            Some(RootCommand::Plugin(PluginArgs {
                command: PluginCommand::Update(PluginUpdateArgs { all: true, .. }),
            }))
        ));

        let args = Args::try_parse_from([
            "red",
            "plugin",
            "install",
            "--path",
            "../languages",
            "--trust-native-grammars",
        ])
        .unwrap();
        assert!(matches!(
            args.command,
            Some(RootCommand::Plugin(PluginArgs {
                command: PluginCommand::Install(PluginInstallArgs {
                    trust_native_grammars: true,
                    ..
                }),
            }))
        ));

        let args = Args::try_parse_from(["red", "language", "trust", "css"]).unwrap();
        assert!(matches!(
            args.command,
            Some(RootCommand::Language(LanguageArgs {
                command: LanguageCommand::Trust(LanguageTrustArgs { language_or_path }),
            })) if language_or_path == "css"
        ));
    }

    #[test]
    fn tool_changes_require_a_single_explicit_action() {
        let parse = |flags: &[&str]| {
            Args::try_parse_from(
                ["red", "language", "tools"]
                    .into_iter()
                    .chain(flags.iter().copied()),
            )
        };
        assert!(parse(&["--json"]).is_ok());
        assert!(parse(&["k1", "--update", "--latest-compatible", "--yes"]).is_ok());
        assert!(parse(&[
            "php",
            "--file",
            "src/a.php",
            "--role",
            "formatter",
            "--locate",
            "/bin/tool"
        ])
        .is_ok());
        assert!(parse(&["rust", "--profile", "glancer", "--yes"]).is_ok());
        assert!(parse(&[
            "ts",
            "--profile",
            "web",
            "--optional",
            "eslint",
            "--optional",
            "extra",
            "--update",
            "--latest-compatible"
        ])
        .is_ok());
        assert!(parse(&["rust", "--profile", "off", "--no-optional"]).is_ok());
        assert!(parse(&[
            "rust",
            "--profile",
            "off",
            "--optional",
            "a",
            "--no-optional"
        ])
        .is_err());
        assert!(parse(&["rust", "--profile", "glancer", "--locate", "/bin/tool"]).is_err());
        assert!(parse(&["rust", "--optional", "extra"]).is_err());
        assert!(parse(&["--profile", "off"]).is_err());
        assert!(parse(&["k1", "--install", "--forget"]).is_err());
        assert!(parse(&["k1", "--yes"]).is_err());
        assert!(parse(&["--update"]).is_err());
        assert!(Args::try_parse_from([
            "red",
            "plugin",
            "install",
            "owner/pack",
            "--no-trust-native-grammars",
            "--trust-native-grammars"
        ])
        .is_err());
    }

    #[test]
    fn utility_flags_reject_files_to_edit() {
        let args = Args::try_parse_from(["red", "--runtime-files", "src/main.rs"]).unwrap();
        assert!(args.validate_utility_args().is_err());

        let args = Args::try_parse_from(["red", "--self-check", "src/main.rs"]).unwrap();
        assert!(args.validate_utility_args().is_err());

        let args = Args::try_parse_from(["red", "--check-config", "src/main.rs"]).unwrap();
        assert!(args.validate_utility_args().is_err());
    }

    #[test]
    fn completions_cover_bash_zsh_fish_powershell_and_elvish() {
        for (name, shell) in [
            ("bash", CompletionShell::Bash),
            ("zsh", CompletionShell::Zsh),
            ("fish", CompletionShell::Fish),
            ("powershell", CompletionShell::Powershell),
            ("elvish", CompletionShell::Elvish),
        ] {
            let args = Args::try_parse_from(["red", "completions", name]).unwrap();
            assert!(matches!(
                args.command,
                Some(RootCommand::Completions(CompletionArgs { shell: parsed })) if parsed == shell
            ));
            let mut script = Vec::new();
            write_completions(shell, &mut script).unwrap();
            let script = String::from_utf8(script).unwrap();
            assert!(script.contains("print-config"), "{name}:\n{script}");
            assert!(script.to_lowercase().contains("red"), "{name}");
        }

        let err = Args::try_parse_from(["red", "completions", "nushell"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidValue);

        let err = Args::try_parse_from(["red", "completions", "fish", "src/main.rs"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::UnknownArgument);

        let mut args = Args::try_parse_from(["red", "completions", "fish"]).unwrap();
        args.files.push("src/main.rs".to_string());
        assert!(args.validate_utility_args().is_err());
    }

    #[test]
    fn parses_version_flag() {
        let err = Args::try_parse_from(["red", "--version"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::DisplayVersion);
    }

    #[test]
    fn strict_requires_agent_check() {
        let err = Args::try_parse_from(["red", "--strict"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument);
    }
}
