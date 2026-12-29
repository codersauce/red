//! Layered configuration loading with diagnostic recovery instead of startup-wide failure.
//!
//! Embedded defaults form the complete baseline, user TOML applies independent
//! overrides, and `-c`/`--config` values are strict final overrides. Invalid user
//! fields are diagnosed and replaced by their corresponding safe defaults when that can
//! be done independently; malformed whole-file input falls back to a deliberately
//! restricted profile. Loading never rewrites the user's configuration.
//!
//! [`LoadedConfig`] retains both the usable [`Config`] and the diagnostics explaining
//! every fallback. Runtime validation can append diagnostics through the same model so
//! the editor has one acknowledgement and display path.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt, fs, io,
    ops::Range,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use crate::action::{KeyAction, Keys};
use crate::assets;
pub use crate::clipboard::ClipboardConfig;
pub use crate::editing_model::EditingModel;
pub use crate::lsp::config::{
    default_language_servers, rust_analyzer_initialization_options, LanguageDocumentConfig,
    LanguageServerConfig, LspConfig,
};
pub(crate) use crate::lsp::config::{BLOOD_EXTENSIONS, PYTHON_EXTENSIONS};
pub use crate::theme::layout::{
    PickerIconStyle, PickerIconsConfig, StatuslineConfig, StatuslineSection,
};

#[path = "config_override.rs"]
mod config_override;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
/// User-facing importance of a recovered configuration problem.
pub enum ConfigDiagnosticSeverity {
    /// Configuration remains usable with a non-critical fallback.
    Warning,
    /// The requested value could not be honored.
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
/// Input layer that produced a configuration diagnostic.
pub enum ConfigDiagnosticSource {
    /// User configuration file at this path.
    UserFile(PathBuf),
    /// Zero-based command-line override index.
    CliOverride(usize),
}

impl fmt::Display for ConfigDiagnosticSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UserFile(path) => write!(formatter, "{}", path.display()),
            Self::CliOverride(index) => write!(formatter, "override #{index}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
/// Source-located configuration problem and the fallback Red selected.
pub struct ConfigDiagnostic {
    /// Diagnostic importance.
    pub severity: ConfigDiagnosticSeverity,
    /// Stable machine-readable diagnostic code.
    pub code: String,
    /// Configuration layer that supplied the invalid value.
    pub source: ConfigDiagnosticSource,
    /// Byte range in the source text, when it can be recovered.
    pub span: Option<Range<usize>>,
    /// One-based source line.
    pub line: Option<usize>,
    /// One-based source column.
    pub column: Option<usize>,
    /// Dotted configuration key path.
    pub path: String,
    /// Human-readable explanation.
    pub message: String,
    /// Safe behavior Red selected instead.
    pub fallback: String,
}

impl ConfigDiagnostic {
    /// Formats a compact source-located diagnostic for terminal output.
    pub fn format(&self) -> String {
        let location = match (self.line, self.column) {
            (Some(line), Some(column)) => format!("{}:{line}:{column}", self.source),
            _ => self.source.to_string(),
        };
        format!(
            "{location}: {} {} at {}: {}; fallback: {}",
            self.code,
            match self.severity {
                ConfigDiagnosticSeverity::Warning => "warning",
                ConfigDiagnosticSeverity::Error => "error",
            },
            self.path,
            self.message,
            self.fallback
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Extent to which loading had to recover from invalid user input.
pub enum ConfigRecovery {
    /// Every supplied value was accepted.
    Clean,
    /// One or more fields fell back independently.
    Partial,
    /// The user file was unusable and a restricted fallback profile was used.
    WholeFileFallback,
}

#[derive(Debug)]
/// Usable configuration paired with all diagnostics from layered loading.
pub struct LoadedConfig {
    /// Effective configuration after defaults, recovery, and overrides.
    pub config: Config,
    /// Problems encountered while producing `config`.
    pub diagnostics: Vec<ConfigDiagnostic>,
    /// Coarse summary of the recovery path.
    pub recovery: ConfigRecovery,
    source_path: PathBuf,
    source_text: String,
    override_fragments: Vec<String>,
}

impl LoadedConfig {
    /// Returns whether loading required no fallback and produced no diagnostics.
    pub fn is_clean(&self) -> bool {
        self.recovery == ConfigRecovery::Clean && self.diagnostics.is_empty()
    }

    /// Renders the merged configuration, including the `-c`/`--config` values
    /// that won over the user file and embedded defaults.
    #[must_use]
    pub fn render_effective_toml(&self) -> String {
        let mut rendered = String::from(
            "# effective configuration\n# precedence: embedded defaults < config.toml < -c/--config\n",
        );
        if self.override_fragments.is_empty() {
            rendered.push_str("# cli overrides: none\n");
        } else {
            rendered.push_str("# cli overrides (later flags win):\n");
            for raw in &self.override_fragments {
                rendered.push_str("#   -c ");
                rendered.push_str(&raw.replace('\n', " "));
                rendered.push('\n');
            }
        }
        rendered.push('\n');
        match toml::to_string_pretty(&self.config) {
            Ok(body) => rendered.push_str(&body),
            Err(error) => {
                rendered.push_str(&format!("# could not render configuration: {error}\n"));
            }
        }
        if !rendered.ends_with('\n') {
            rendered.push('\n');
        }
        rendered
    }

    /// Returns the user configuration file whose contents produced this snapshot.
    #[must_use]
    pub fn source_path(&self) -> &Path {
        &self.source_path
    }

    /// Returns legacy server definitions explicitly supplied by the user or CLI.
    #[must_use]
    pub fn explicit_language_server_names(&self) -> HashSet<String> {
        self.explicit_names_at_path("lsp", "servers")
            .into_iter()
            .filter(|name| self.config.lsp.servers.contains_key(name))
            .collect()
    }

    /// Check only explicitly selected executables. Built-in servers are optional.
    pub fn check_server_commands(&mut self) {
        if !self.config.lsp.enabled {
            return;
        }
        let mut paths = HashMap::new();
        for value in self
            .source_text
            .parse::<toml::Value>()
            .into_iter()
            .chain(self.cli_overrides())
        {
            if let Some(servers) = value
                .get("lsp")
                .and_then(|l| l.get("servers"))
                .and_then(toml::Value::as_table)
            {
                for (name, server) in servers {
                    if server.get("command").is_some() {
                        paths.insert(
                            name.clone(),
                            vec![
                                "lsp".into(),
                                "servers".into(),
                                name.clone(),
                                "command".into(),
                            ],
                        );
                    }
                }
            }
        }
        for (id, language) in &self.config.languages {
            if self.config.package_language_ids.contains(id) {
                continue;
            }
            if let Some(lsp) = &language.lsp {
                if lsp.command.is_some() {
                    paths
                        .entry(lsp.server.as_ref().unwrap_or(id).clone())
                        .or_insert_with(|| {
                            vec![
                                "languages".into(),
                                id.clone(),
                                "lsp".into(),
                                "command".into(),
                            ]
                        });
                }
            }
        }
        for (name, path) in paths {
            let Some(server) = self.config.lsp.servers.get(&name) else {
                continue;
            };
            if crate::utils::find_executable_with_path(
                &server.command,
                server.env.get("PATH").map(String::as_str),
            )
            .is_none()
            {
                self.add_runtime_diagnostic(
                    "CFG402",
                    ConfigDiagnosticSeverity::Warning,
                    &path,
                    format!(
                        "cannot find executable `{}` for {name}. Check the command and server PATH",
                        server.command
                    ),
                    "the server cannot start until the executable is available",
                );
            }
        }
    }

    /// Returns legacy comment templates explicitly supplied by the user or CLI.
    #[must_use]
    pub fn explicit_comment_language_names(&self) -> HashSet<String> {
        self.explicit_names_at_path("commenting", "languages")
    }

    fn explicit_names_at_path(&self, section: &str, entries: &str) -> HashSet<String> {
        let mut names = HashSet::new();
        let mut consider = |value: &toml::Value| {
            if let Some(table) = value
                .get(section)
                .and_then(|section| section.get(entries))
                .and_then(toml::Value::as_table)
            {
                names.extend(table.keys().cloned());
            }
        };
        if let Ok(value) = self.source_text.parse::<toml::Value>() {
            consider(&value);
        }
        for value in self.cli_overrides() {
            consider(&value);
        }
        names
    }

    /// Parsed launch overrides in precedence order. Frontends can distinguish
    /// settings supplied on the command line from values in the shared file.
    pub fn cli_overrides(&self) -> impl Iterator<Item = toml::Value> + '_ {
        self.override_fragments
            .iter()
            .filter_map(|raw| config_override::parse_config_override(raw).ok())
    }

    /// Adds a post-load validation problem using the original user source.
    pub fn add_runtime_diagnostic(
        &mut self,
        code: &str,
        severity: ConfigDiagnosticSeverity,
        path: &[String],
        message: impl Into<String>,
        fallback: impl Into<String>,
    ) {
        self.diagnostics.push(diagnostic_for_path(
            &self.source_text,
            ConfigDiagnosticSource::UserFile(self.source_path.clone()),
            code,
            severity,
            path,
            message.into(),
            fallback.into(),
        ));
        if self.recovery == ConfigRecovery::Clean {
            self.recovery = ConfigRecovery::Partial;
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UpdateMode {
    /// Check once per day and install a newer stable release in the background.
    ///
    /// Installations the standalone updater doesn't own fall back to notifying.
    #[default]
    Auto,
    /// Check once per day and notify when a stable release is available.
    Notify,
    /// Disable automatic checks; explicit update commands remain available.
    Off,
}

#[derive(Debug, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct UpdateConfig {
    pub mode: UpdateMode,
    /// Opt in to daily upstream version checks for active pack tools.
    pub language_tools: bool,
}

/// Optional automatic theme switching preferences.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceConfig {
    pub mode: AppearanceMode,
    pub light_theme: Option<String>,
    pub dark_theme: Option<String>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppearanceMode {
    #[default]
    Fixed,
    Terminal,
}

/// Reviewed tool choices derived at startup and language reload only.
/// `language_tools` fills and reads them; they live here because `Config` carries them.
#[derive(Default, Debug, Clone)]
pub struct EffectiveTools {
    pub(crate) explicit: HashSet<String>,
    pub(crate) formatters: BTreeMap<String, BTreeMap<PathBuf, LanguageFormatterConfig>>,
}

#[derive(Debug, Serialize, Deserialize, Default)]
/// Complete effective editor configuration.
///
/// Optional scalar fields preserve whether the user supplied a value while
/// access sites apply embedded defaults. Collections use Serde defaults so
/// older user files remain compatible.
pub struct Config {
    #[serde(flatten)]
    pub indentation: IndentationConfig,
    /// Editing grammar used for document windows.
    #[serde(default)]
    pub editing_model: EditingModel,
    /// Per-mode key mappings.
    pub keys: Keys,
    /// Runtime theme name.
    pub theme: String,
    #[serde(default)]
    pub appearance: AppearanceConfig,
    /// Paint blood mode with slow trails and fewer drops, so it flashes less.
    #[serde(default)]
    pub calm_blood: bool,
    /// Cursor shape by editor mode.
    #[serde(default)]
    pub cursor: CursorConfig,
    /// Native window settings. Revide validates this table without linking
    /// graphics dependencies into the terminal binary.
    #[serde(default, skip_serializing_if = "toml::Table::is_empty")]
    pub revide: toml::Table,
    /// User plugin name-to-path overrides.
    #[serde(default)]
    pub plugins: HashMap<String, String>,
    /// Plugin names excluded from discovery or activation.
    #[serde(default)]
    pub disabled_plugins: Vec<String>,
    /// Name-to-path entries that `disabled_plugins` or `disable_ai` removed from
    /// `plugins`, kept so status views can still list them.
    #[serde(skip)]
    pub disabled_plugin_paths: HashMap<String, String>,
    /// Capabilities granted to individual plugins.
    #[serde(default)]
    pub plugin_permissions: HashMap<String, PluginPermissions>,
    /// Plugin-specific JSON-compatible settings.
    #[serde(default)]
    pub plugin_config: HashMap<String, Value>,
    /// Log destination override.
    pub log_file: Option<String>,
    /// Lines moved per terminal mouse-wheel event.
    pub mouse_scroll_lines: Option<usize>,
    /// Preferred visible lines retained above and below the cursor.
    pub scrolloff: Option<usize>,
    /// Whether long lines wrap to continuation rows.
    pub wrap: Option<bool>,
    /// Render tables in Markdown buffers, revealing source while editing. Defaults to on.
    pub markdown_tables: Option<bool>,
    /// Hide inline Markdown syntax when wrapping, so links and emphasis use the
    /// width of the visible text. Defaults to on. The cursor line is shown raw
    /// while editing or when the cursor enters a concealed span.
    pub markdown_conceal: Option<bool>,
    /// Conceal `==highlight==` markers and paint the text like `<mark>`.
    /// Defaults to on. This is not CommonMark, so it has its own switch.
    pub markdown_extended_marks: Option<bool>,
    /// Render Mermaid fences as text diagrams. Defaults to on. The cursor
    /// inside a diagram, and any non-Normal mode on that range, shows the
    /// fence source. A diagram that cannot be parsed stays visible.
    pub markdown_mermaid: Option<bool>,
    /// Render a leading YAML frontmatter block as a key/value table. Defaults
    /// to on. The cursor inside the block shows the source. A block that is
    /// not flat pairs stays as source.
    pub markdown_frontmatter: Option<bool>,
    /// Render `$...$` and `$$...$$` math as Unicode. Defaults to off, because
    /// `$` is common in prose and shell snippets. Only unambiguous delimiters
    /// render. The cursor inside an expression shows the source.
    pub markdown_math: Option<bool>,
    /// How standalone Markdown images are drawn. Defaults to automatic detection.
    #[serde(default)]
    pub markdown_images: MarkdownImagesMode,
    /// Maximum screen rows reserved for one inline Markdown image.
    #[serde(default = "default_markdown_image_max_height")]
    pub markdown_image_max_height: usize,
    /// Focus after opening a Markdown link in its remembered split.
    #[serde(default)]
    pub markdown_link_split_focus: MarkdownLinkSplitFocus,
    /// Wrap directional window focus across opposite editor edges. Defaults to on.
    pub wrap_window_navigation: Option<bool>,
    /// Show the cursor line's absolute number and distances on other lines.
    /// Defaults to off.
    pub relative_line_numbers: Option<bool>,
    /// Indent wrapped continuation rows to the line's leading whitespace,
    /// like vim's 'breakindent'. Defaults to on.
    pub breakindent: Option<bool>,
    /// Horizontal columns moved when the cursor leaves an unwrapped viewport.
    pub sidescroll: Option<usize>,
    /// Preferred visible columns retained beside the cursor.
    pub sidescrolloff: Option<usize>,
    /// Show the startup splash when red opens without file arguments.
    /// Defaults to on.
    pub splash: Option<bool>,
    /// Announce each newly installed Red release once after interactive startup.
    /// Defaults to on.
    #[serde(default)]
    pub show_whats_new: Option<bool>,
    /// Refresh bundled release notes from the matching published GitHub release.
    /// Defaults to on.
    #[serde(default)]
    pub fetch_release_notes: Option<bool>,
    /// Stable-release update notification policy.
    #[serde(default)]
    pub updates: UpdateConfig,
    /// Retain inline conversations in local editor recovery snapshots. Defaults to on.
    #[serde(default)]
    pub persist_inline_history: Option<bool>,
    /// Interactive search behavior.
    #[serde(default)]
    pub search: SearchConfig,
    /// Insert-mode completion sources and automatic triggering.
    #[serde(default)]
    pub completion: CompletionConfig,
    /// Non-modal callable signatures shown near the Insert-mode cursor.
    #[serde(default)]
    pub signature_help: SignatureHelpConfig,
    /// Opt-in AI inline completion, independent of ordinary language servers.
    #[serde(default)]
    pub copilot: crate::copilot::CopilotConfig,
    /// Picker layout behavior.
    #[serde(default)]
    pub picker: PickerConfig,
    /// Ordered status-line sections and icon presentation.
    #[serde(default)]
    pub statusline: StatuslineConfig,
    /// Delayed key-prefix guide behavior.
    #[serde(default)]
    pub key_hints: KeyHintsConfig,
    /// Terminal windows.
    #[serde(default)]
    pub terminal: TerminalConfig,
    /// System clipboard integration.
    #[serde(default)]
    pub clipboard: ClipboardConfig,
    /// Language-server routing and behavior.
    #[serde(default)]
    pub lsp: LspConfig,
    /// Document formatting behavior shared by language servers and external tools.
    #[serde(default)]
    pub formatting: FormattingConfig,
    /// User-defined syntax, grammar, formatting, and language-server definitions.
    #[serde(default)]
    pub languages: HashMap<String, LanguageConfig>,
    /// Associations and content rules are independent of syntax providers.
    #[serde(default)]
    pub filetypes: red_filetype::Options,
    /// Package defaults fill gaps. Only a user selector replaces a stock rule.
    #[serde(skip)]
    pub package_language_ids: HashSet<String>,
    /// Per-profile tool choices. Never serialized into user or package TOML.
    #[serde(skip)]
    pub package_tools: EffectiveTools,
    /// Language-specific templates used by Vim-style line commenting.
    #[serde(default)]
    pub commenting: CommentingConfig,
    /// Matching-token navigation.
    #[serde(default)]
    pub matchit: MatchitConfig,
    /// Disable every agent surface, adapter check, and process launch.
    #[serde(default = "default_false")]
    pub disable_ai: bool,
    /// Unsupported development escape hatch set by `--no-typecheck`.
    #[serde(default, skip_serializing)]
    pub disable_plugin_typecheck: bool,
    /// Codex adapter launch configuration.
    #[serde(default)]
    pub agent: AgentConfig,
    /// Diagnostic presentation in the editor gutter.
    #[serde(default)]
    pub diagnostics: DiagnosticsConfig,
    /// Whether diagnostics appear in editor UI.
    #[serde(default = "default_true")]
    pub show_diagnostics: bool,
    /// Whether split borders use only ASCII characters.
    #[serde(default = "default_false")]
    pub window_borders_ascii: bool,
    /// Number of files supplied at startup; runtime-only context.
    #[serde(default, skip_serializing)]
    pub startup_file_count: usize,
    /// Whether startup already restored a core-owned recovery snapshot.
    #[serde(default, skip_serializing)]
    pub startup_session_resumed: bool,
}

/// Optional Codex extension categories that Red may expose to Agent sessions.
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum AgentCodexFeature {
    Apps,
    Connectors,
    Plugins,
    RemotePlugin,
    SkillMcpDependencyInstall,
    OrchestratorMcp,
}

impl AgentCodexFeature {
    /// Returns the matching Codex feature-config key when one exists.
    pub(crate) const fn config_key(self) -> Option<&'static str> {
        match self {
            Self::Apps => Some("apps"),
            Self::Connectors => Some("connectors"),
            Self::Plugins => Some("plugins"),
            Self::RemotePlugin => Some("remote_plugin"),
            Self::SkillMcpDependencyInstall => Some("skill_mcp_dependency_install"),
            Self::OrchestratorMcp => None,
        }
    }
}

/// Agent provider, executable overrides and shared editor policy.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AgentConfig {
    /// Provider for the Agent pane. Inline assist and commit messages use Codex.
    #[serde(default)]
    pub backend: crate::agent_backend::ids::BackendKind,
    /// Claude Code executable override. Codex-specific arguments and environment
    /// entries are never passed to Claude.
    pub claude_command: Option<String>,
    /// oh-my-pi executable override. Codex-specific arguments are never passed to it.
    pub omp_command: Option<String>,
    /// The model that Flare asks: a name that the configured provider knows, or a Codex
    /// family such as `luna`. Without it, Red chooses.
    pub flare_model: Option<String>,
    /// Explicitly granted read-only Lua commands, in plugin-id/Command form.
    #[serde(default)]
    pub plugin_commands: Vec<String>,
    /// Codex executable override. Red uses `codex` from PATH when absent.
    pub command: Option<String>,
    /// Additional arguments appended to the Codex command.
    #[serde(default)]
    pub args: Vec<String>,
    /// Environment additions supplied only to the Codex child process.
    #[serde(default)]
    pub env: HashMap<String, String>,
    /// Let the Codex sidebar use its configured execution environment and approval policy.
    #[serde(default = "default_true")]
    pub native_codex: bool,
    /// Keep agent markers static.
    #[serde(default)]
    pub reduced_motion: bool,
    /// Preview committed changes while the Agent pane has focus.
    #[serde(default)]
    pub follow_tool_calls: bool,
    /// Apply exact-target inline edits immediately as unsaved, undoable transactions.
    #[serde(default = "default_true")]
    pub auto_apply_inline_edits: bool,
    /// Permit Agent tools to inspect or change paths matching Red's secret-name heuristic.
    #[serde(default)]
    pub allow_sensitive_paths: bool,
    /// Existing Codex MCP server names that Red may enable for Agent sessions.
    #[serde(default)]
    pub enabled_mcp_servers: Vec<String>,
    /// Codex extension categories that Red may enable for Agent sessions.
    #[serde(default)]
    pub enabled_codex_features: Vec<AgentCodexFeature>,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            backend: Default::default(),
            claude_command: None,
            omp_command: None,
            flare_model: None,
            command: None,
            args: Vec::new(),
            env: HashMap::new(),
            native_codex: true,
            reduced_motion: false,
            follow_tool_calls: false,
            auto_apply_inline_edits: true,
            allow_sensitive_paths: false,
            plugin_commands: Vec::new(),
            enabled_mcp_servers: Vec::new(),
            enabled_codex_features: Vec::new(),
        }
    }
}

/// Diagnostic presentation layered on top of the master `show_diagnostics` switch.
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticsConfig {
    /// Show one severity-aware sign for each line that has diagnostics.
    #[serde(default = "default_true")]
    pub gutter_signs: bool,
    /// Glyph family used for diagnostic gutter signs.
    #[serde(default)]
    pub icon_style: PickerIconStyle,
}

impl Default for DiagnosticsConfig {
    fn default() -> Self {
        Self {
            gutter_signs: true,
            icon_style: PickerIconStyle::NerdFont,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
/// Picker layout and hierarchy presentation.
pub struct PickerConfig {
    /// Whether the query row appears above or below results.
    #[serde(default)]
    pub input_position: PickerInputPosition,
    /// Draw hierarchy connectors for picker rows that expose tree metadata.
    #[serde(default = "default_true")]
    pub tree_guides: bool,
    #[serde(default)]
    pub icons: PickerIconsConfig,
}

/// Configuration for terminal windows.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct TerminalConfig {
    /// The one key a focused terminal keeps. It starts window commands; pressing it
    /// twice sends it to the program.
    pub prefix: String,
    /// Shell to start. Defaults to `$SHELL`, or `%COMSPEC%` on Windows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// Lines of output kept above the screen.
    pub scrollback_lines: usize,
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self {
            prefix: "Ctrl-w".to_string(),
            shell: None,
            scrollback_lines: 10_000,
        }
    }
}

/// Configuration for the delayed keymap-prefix guide.
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub struct KeyHintsConfig {
    /// Show available key continuations after entering a configured prefix.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Delay before the prefix guide is shown.
    #[serde(default = "default_key_hint_delay_ms")]
    pub delay_ms: u64,
}

impl Default for KeyHintsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            delay_ms: default_key_hint_delay_ms(),
        }
    }
}

fn default_key_hint_delay_ms() -> u64 {
    250
}

impl Default for PickerConfig {
    fn default() -> Self {
        Self {
            input_position: PickerInputPosition::Bottom,
            tree_guides: true,
            icons: PickerIconsConfig::default(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
/// Vertical placement of the picker query row.
pub enum PickerInputPosition {
    /// Place input before results.
    Top,
    /// Place input after results.
    #[default]
    Bottom,
}

/// Terminal rendering used for standalone Markdown images.
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "snake_case")]
pub enum MarkdownImagesMode {
    /// Query the terminal, then fall back to half-blocks and a text placeholder.
    #[default]
    Auto,
    /// Kitty graphics protocol, including Ghostty and WezTerm.
    Kitty,
    /// iTerm2 inline images protocol, including VS Code's terminal.
    Iterm2,
    /// Sixel, including foot, mlterm, and recent Windows Terminal.
    Sixel,
    /// Unicode upper-half-block cells in truecolor.
    Halfblocks,
    /// Do not draw pixels. Show a one-line placeholder away from the cursor.
    Off,
}

fn default_markdown_image_max_height() -> usize {
    16
}

/// Which pane retains focus when a Markdown link opens in its destination.
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum MarkdownLinkSplitFocus {
    /// Keep reading the source document.
    #[default]
    Source,
    /// Inspect the opened destination immediately.
    Target,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
/// Language-specific comment templates keyed by canonical language or extension.
pub struct CommentingConfig {
    /// Preferred source width for manual and automatic comment formatting.
    #[serde(default = "default_comment_text_width")]
    pub text_width: usize,
    /// Wrap line comments as insert-mode typing crosses `text_width`.
    #[serde(default = "default_true")]
    pub auto_wrap: bool,
    /// Continue a recognized line-comment leader after Enter in Insert mode.
    #[serde(default = "default_true")]
    pub continue_on_enter: bool,
    /// Continue a recognized line-comment leader for Normal-mode `o` and `O`.
    #[serde(default = "default_true")]
    pub continue_on_open_line: bool,
    /// Templates containing one placeholder for the original line contents.
    #[serde(default = "default_comment_templates")]
    pub languages: HashMap<String, String>,
}

impl Default for CommentingConfig {
    fn default() -> Self {
        Self {
            text_width: default_comment_text_width(),
            auto_wrap: true,
            continue_on_enter: true,
            continue_on_open_line: true,
            languages: default_comment_templates(),
        }
    }
}

const fn default_comment_text_width() -> usize {
    100
}

fn default_comment_templates() -> HashMap<String, String> {
    [
        ("bash", "# %s"),
        ("c", "// %s"),
        ("cc", "// %s"),
        ("conf", "# %s"),
        ("confini", "# %s"),
        ("dosini", "; %s"),
        ("gitconfig", "# %s"),
        ("cpp", "// %s"),
        ("css", "/* %s */"),
        ("cxx", "// %s"),
        ("fish", "# %s"),
        ("go", "// %s"),
        ("h", "// %s"),
        ("hpp", "// %s"),
        ("html", "<!-- %s -->"),
        ("husk", "// %s"),
        ("java", "// %s"),
        ("javascript", "// %s"),
        ("jsonc", "// %s"),
        ("jsx", "// %s"),
        ("lua", "-- %s"),
        ("markdown", "<!-- %s -->"),
        ("powershell", "# %s"),
        ("python", "# %s"),
        ("blood", "// %s"),
        ("rust", "// %s"),
        ("scss", "/* %s */"),
        ("sql", "-- %s"),
        ("toml", "# %s"),
        ("tsx", "// %s"),
        ("typescript", "// %s"),
        ("xml", "<!-- %s -->"),
        ("yaml", "# %s"),
    ]
    .into_iter()
    .map(|(language, template)| (language.to_string(), template.to_string()))
    .collect()
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PluginPermissions {
    /// Executables this plugin may launch through the process API.
    ///
    /// Entries are matched exactly against the requested command. Red does
    /// not invoke a shell when launching plugin processes.
    #[serde(default)]
    pub process: Vec<String>,
    /// Additional host environment variables inherited by this plugin's RPC process.
    #[serde(default)]
    pub inherit_env: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
/// Matching-token navigation configuration.
pub struct MatchitConfig {
    /// Master switch for matching-token navigation.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Literal opener/closer pairs.
    #[serde(default = "default_matchit_pairs")]
    pub pairs: Vec<[String; 2]>,
    /// Language-specific token groups keyed by normalized extension.
    #[serde(default)]
    pub languages: HashMap<String, MatchitLanguageConfig>,
}

impl Default for MatchitConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            pairs: default_matchit_pairs(),
            languages: HashMap::new(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
/// Language-specific groups whose members cycle as matching tokens.
pub struct MatchitLanguageConfig {
    /// Ordered groups of equivalent matching constructs.
    #[serde(default)]
    pub groups: Vec<Vec<String>>,
}

fn default_matchit_pairs() -> Vec<[String; 2]> {
    vec![
        ["(".to_string(), ")".to_string()],
        ["{".to_string(), "}".to_string()],
        ["[".to_string(), "]".to_string()],
    ]
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
/// Interactive search policy.
pub struct SearchConfig {
    /// Update the current match while the query changes.
    #[serde(default = "default_true")]
    pub incsearch: bool,
    /// Keep matches highlighted after search completes.
    #[serde(default = "default_true")]
    pub hlsearch: bool,
    /// Continue searching from the opposite buffer end.
    #[serde(default = "default_true")]
    pub wrapscan: bool,
    /// Compare case-insensitively by default.
    #[serde(default = "default_false")]
    pub ignorecase: bool,
    /// Restore case sensitivity when the query contains uppercase characters.
    #[serde(default = "default_false")]
    pub smartcase: bool,
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            incsearch: true,
            hlsearch: true,
            wrapscan: true,
            ignorecase: false,
            smartcase: false,
        }
    }
}

/// How the completion menu shares the editor with inline AI suggestions.
#[derive(Debug, Default, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InlineCompletionMode {
    #[default]
    PopupFirst,
    Coordinated,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
/// Insert-mode completion behavior shared by buffer and language-server sources.
pub struct CompletionConfig {
    /// Enable ordinary completion, including explicit requests. Independent of Copilot.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Whether compatible inline suggestions may extend the selected menu item.
    #[serde(default)]
    pub inline_mode: InlineCompletionMode,
    /// Request completion after an identifier prefix is typed.
    #[serde(default = "default_true")]
    pub auto_trigger: bool,
    /// Minimum identifier prefix length required for automatic completion.
    #[serde(default = "default_completion_min_prefix_length")]
    pub min_prefix_length: usize,
    /// Quiet period after typing before automatic completion is requested.
    #[serde(default = "default_completion_debounce_ms")]
    pub debounce_ms: u64,
    /// Include matching words from open buffers alongside LSP candidates.
    #[serde(default = "default_true")]
    pub buffer_words: bool,
    /// Maximum number of buffer-word candidates collected for one request.
    #[serde(default = "default_completion_max_buffer_words")]
    pub max_buffer_words: usize,
}

impl Default for CompletionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            inline_mode: InlineCompletionMode::default(),
            auto_trigger: true,
            min_prefix_length: default_completion_min_prefix_length(),
            debounce_ms: default_completion_debounce_ms(),
            buffer_words: true,
            max_buffer_words: default_completion_max_buffer_words(),
        }
    }
}

fn default_completion_min_prefix_length() -> usize {
    1
}

/// Automatic signature-help presentation; explicit invocation remains available.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct SignatureHelpConfig {
    pub auto_trigger: bool,
    pub debounce_ms: u64,
    pub show_documentation: bool,
}

impl Default for SignatureHelpConfig {
    fn default() -> Self {
        Self {
            auto_trigger: true,
            debounce_ms: 120,
            show_documentation: true,
        }
    }
}

fn default_completion_debounce_ms() -> u64 {
    0
}

fn default_completion_max_buffer_words() -> usize {
    100
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
/// Terminal cursor shape requested for an editor mode.
pub enum CursorShape {
    /// Leave cursor shape selection to the terminal.
    #[default]
    Default,
    /// Blinking full cell.
    BlinkingBlock,
    /// Steady full cell.
    SteadyBlock,
    /// Blinking underline.
    BlinkingUnderscore,
    /// Steady underline.
    SteadyUnderscore,
    /// Blinking vertical bar.
    BlinkingBar,
    /// Steady vertical bar.
    SteadyBar,
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
/// Cursor shape selected for each editor mode.
pub struct CursorConfig {
    /// Normal mode.
    #[serde(default)]
    pub normal: CursorShape,
    /// Insert mode.
    #[serde(default = "cursor_shape_steady_bar")]
    pub insert: CursorShape,
    /// Command-line mode.
    #[serde(default)]
    pub command: CursorShape,
    /// Search prompt mode.
    #[serde(default)]
    pub search: CursorShape,
    /// Characterwise visual mode.
    #[serde(default)]
    pub visual: CursorShape,
    /// Linewise visual mode.
    #[serde(default)]
    pub visual_line: CursorShape,
    /// Blockwise visual mode.
    #[serde(default)]
    pub visual_block: CursorShape,
    /// Waiting or busy mode.
    #[serde(default = "cursor_shape_steady_underscore")]
    pub waiting: CursorShape,
}

impl Default for CursorConfig {
    fn default() -> Self {
        Self {
            normal: CursorShape::Default,
            insert: CursorShape::SteadyBar,
            command: CursorShape::Default,
            search: CursorShape::Default,
            visual: CursorShape::Default,
            visual_line: CursorShape::Default,
            visual_block: CursorShape::Default,
            waiting: CursorShape::SteadyUnderscore,
        }
    }
}

fn cursor_shape_steady_bar() -> CursorShape {
    CursorShape::SteadyBar
}

fn cursor_shape_steady_underscore() -> CursorShape {
    CursorShape::SteadyUnderscore
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
/// Selects the formatting backend used for explicit and save-time formatting.
pub enum FormattingProvider {
    /// Prefer a configured external formatter and otherwise ask the language server.
    #[default]
    Auto,
    /// Use only the language pack's external formatter.
    External,
    /// Use only language-server formatting.
    Lsp,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
/// Global document formatting behavior.
pub struct FormattingConfig {
    /// Reindent pasted code and request language-server range formatting when available.
    #[serde(default = "default_true")]
    pub on_paste: bool,
    /// Format supported documents immediately before saving them. Defaults to on.
    #[serde(default = "default_true")]
    pub on_save: bool,
    /// Remove trailing spaces and tabs before save-time formatting.
    #[serde(default = "default_true")]
    pub trim_trailing_whitespace: bool,
    /// Language ids whose trailing whitespace must remain untouched.
    #[serde(default = "default_trailing_whitespace_exclusions")]
    pub trim_trailing_whitespace_exclude: Vec<String>,
    /// Backend selected for explicit and save-time formatting.
    #[serde(default)]
    pub provider: FormattingProvider,
}

fn default_trailing_whitespace_exclusions() -> Vec<String> {
    vec!["gitcommit".to_string(), "markdown".to_string()]
}

impl Default for FormattingConfig {
    fn default() -> Self {
        Self {
            on_paste: true,
            on_save: true,
            trim_trailing_whitespace: true,
            trim_trailing_whitespace_exclude: default_trailing_whitespace_exclusions(),
            provider: FormattingProvider::default(),
        }
    }
}

/// Overrides for tab display, editing, and automatic indentation.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct IndentationConfig {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_tabstop"
    )]
    pub tabstop: Option<usize>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_shiftwidth"
    )]
    pub shiftwidth: Option<usize>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_softtabstop"
    )]
    pub softtabstop: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expandtab: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smarttab: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shiftround: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copyindent: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preserveindent: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_variable_stops"
    )]
    pub vartabstop: Option<Vec<usize>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_variable_stops"
    )]
    pub varsofttabstop: Option<Vec<usize>>,
}

impl IndentationConfig {
    pub(crate) fn overlay(&self, overrides: &Self) -> Self {
        Self {
            tabstop: overrides.tabstop.or(self.tabstop),
            shiftwidth: overrides.shiftwidth.or(self.shiftwidth),
            softtabstop: overrides.softtabstop.or(self.softtabstop),
            expandtab: overrides.expandtab.or(self.expandtab),
            smarttab: overrides.smarttab.or(self.smarttab),
            shiftround: overrides.shiftround.or(self.shiftround),
            copyindent: overrides.copyindent.or(self.copyindent),
            preserveindent: overrides.preserveindent.or(self.preserveindent),
            vartabstop: overrides
                .vartabstop
                .as_ref()
                .or(self.vartabstop.as_ref())
                .cloned(),
            varsofttabstop: overrides
                .varsofttabstop
                .as_ref()
                .or(self.varsofttabstop.as_ref())
                .cloned(),
        }
    }
}

// Bound the size of a single whitespace expansion and its display coordinates.
const MAX_TAB_OPTION_WIDTH: usize = 9999;

fn deserialize_tabstop<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<usize>, D::Error> {
    let width = usize::deserialize(deserializer)?;
    if !(1..=MAX_TAB_OPTION_WIDTH).contains(&width) {
        return Err(serde::de::Error::custom(
            "tabstop must be between 1 and 9999",
        ));
    }
    Ok(Some(width))
}

fn deserialize_shiftwidth<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<usize>, D::Error> {
    let width = usize::deserialize(deserializer)?;
    if width > MAX_TAB_OPTION_WIDTH {
        return Err(serde::de::Error::custom(
            "shiftwidth must be between 0 and 9999",
        ));
    }
    Ok(Some(width))
}

fn deserialize_softtabstop<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<i64>, D::Error> {
    let width = i64::deserialize(deserializer)?;
    if width > MAX_TAB_OPTION_WIDTH as i64 {
        return Err(serde::de::Error::custom("softtabstop must be at most 9999"));
    }
    Ok(Some(width))
}

fn deserialize_variable_stops<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<usize>>, D::Error> {
    let widths = Vec::<usize>::deserialize(deserializer)?;
    if widths
        .iter()
        .any(|width| !(1..=MAX_TAB_OPTION_WIDTH).contains(width))
    {
        return Err(serde::de::Error::custom(
            "tab stop widths must be between 1 and 9999",
        ));
    }
    Ok(Some(widths))
}

/// One configurable language shared by highlighting, editing, and LSP routing.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LanguageConfig {
    #[serde(flatten)]
    pub indentation: IndentationConfig,
    /// Case-insensitive file extensions, with or without leading dots.
    #[serde(default)]
    pub extensions: Vec<String>,
    /// Case-sensitive exact file names, such as `Dockerfile` or `Makefile`.
    #[serde(default)]
    pub filenames: Vec<String>,
    /// Interpreter basenames recognized in a first-line shebang.
    #[serde(default)]
    pub shebangs: Vec<String>,
    /// Additional names accepted by syntax selection and injected fenced blocks.
    #[serde(default)]
    pub aliases: Vec<String>,
    /// Vim-style line-comment template containing a single `%s` placeholder.
    #[serde(default)]
    pub comment: Option<String>,
    /// Preferred source width for comments in this language.
    #[serde(default)]
    pub text_width: Option<usize>,
    /// Preferred indentation width for files recognized as this language.
    #[serde(default)]
    pub indent_width: Option<usize>,
    /// Bundled or explicitly trusted native Tree-sitter grammar.
    #[serde(default)]
    pub grammar: Option<LanguageGrammarConfig>,
    /// Language-server launch and settings associated with this language.
    #[serde(default)]
    pub lsp: Option<LanguageLspConfig>,
    /// External stdin-to-stdout formatter supplied by the language pack.
    #[serde(default)]
    pub formatter: Option<LanguageFormatterConfig>,
}

/// One external formatter launched directly with the document on stdin.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LanguageFormatterConfig {
    /// Human-readable formatter name shown in editor feedback.
    pub name: String,
    /// Formatter executable launched without a shell.
    pub command: String,
    /// Arguments with optional `{file}` and `{workspace}` placeholders.
    #[serde(default)]
    pub args: Vec<String>,
    /// Files or directories searched upward to select the working directory.
    #[serde(default)]
    pub root_markers: Vec<String>,
    /// Environment additions supplied only to the formatter process.
    #[serde(default)]
    pub env: HashMap<String, String>,
}

/// Source, highlighting queries, and platform artifacts for one grammar.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LanguageGrammarConfig {
    /// Existing bundled grammar to reuse rather than opening native code.
    #[serde(default)]
    pub builtin: Option<String>,
    /// Shared-library path; relative package paths remain inside their package.
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// Exported grammar symbol; defaults to `tree_sitter_<language>`.
    #[serde(default)]
    pub symbol: Option<String>,
    /// Ordered paths to Tree-sitter highlight query files.
    #[serde(default)]
    pub highlights: Vec<PathBuf>,
    /// Ordered paths to Tree-sitter structural text-object query files.
    #[serde(default)]
    pub textobjects: Vec<PathBuf>,
    /// Ordered paths to Red indentation query files.
    #[serde(default)]
    pub indents: Vec<PathBuf>,
    /// Optional Tree-sitter injection query file.
    #[serde(default)]
    pub injections: Option<PathBuf>,
    /// Explicit consent to loading this exact configuration-owned native grammar.
    #[serde(default)]
    pub trusted: bool,
    /// Package-bundled or downloadable native artifacts by Rust target triple.
    #[serde(default)]
    pub targets: BTreeMap<String, LanguageGrammarArtifact>,
}

/// One bundled or SHA-256-verified downloadable platform grammar.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LanguageGrammarArtifact {
    /// Package-relative bundled grammar shared library.
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// GitHub HTTPS release artifact URL.
    #[serde(default)]
    pub url: Option<String>,
    /// Expected lowercase or uppercase SHA-256 artifact digest.
    #[serde(default)]
    pub sha256: Option<String>,
}

/// Language-local launch and dynamic `workspace/configuration` settings.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LanguageLspConfig {
    /// Existing named server to reuse instead of declaring a new executable.
    #[serde(default)]
    pub server: Option<String>,
    /// Language-server executable launched directly, without a shell.
    #[serde(default)]
    pub command: Option<String>,
    /// Command-line arguments supplied to the language server.
    #[serde(default)]
    pub args: Vec<String>,
    /// Workspace root markers searched from the document's parent directory.
    #[serde(default)]
    pub root_markers: Vec<String>,
    /// Environment additions supplied only to the language-server process.
    #[serde(default)]
    pub env: HashMap<String, String>,
    /// JSON initialization options included in the LSP initialize request.
    #[serde(default)]
    pub initialization_options: Option<Value>,
    /// JSON settings returned to server `workspace/configuration` requests.
    #[serde(default)]
    pub settings: Option<Value>,
    /// Optional display name reported for the workspace folder.
    #[serde(default)]
    pub workspace_name: Option<String>,
}

impl Config {
    /// Shared config and CLI overrides win over optional desktop-only defaults.
    pub fn revide_settings(&self, defaults: toml::Table) -> toml::Value {
        let mut value = toml::Value::Table(defaults);
        Merge::Settings.apply(&mut value, toml::Value::Table(self.revide.clone()));
        value
    }

    /// Materializes language-local comment templates and LSP document selectors.
    pub fn apply_language_definitions(
        &mut self,
        explicit_servers: &HashSet<String>,
        explicit_comment_languages: &HashSet<String>,
    ) -> anyhow::Result<()> {
        let mut languages = self.languages.iter().collect::<Vec<_>>();
        languages.sort_unstable_by_key(|(id, _)| *id);
        for (id, language) in languages {
            if let Some(comment) = &language.comment {
                anyhow::ensure!(
                    comment.matches("%s").count() == 1,
                    "language `{id}` comment must contain exactly one `%s` placeholder"
                );
                if !explicit_comment_languages.contains(id) {
                    self.commenting
                        .languages
                        .insert(id.clone(), comment.clone());
                }
            }
            if let Some(width) = language.indent_width {
                anyhow::ensure!(width > 0, "language `{id}` indent_width must be positive");
            }

            let Some(lsp) = &language.lsp else {
                continue;
            };
            let server_name = lsp.server.as_deref().unwrap_or(id);
            anyhow::ensure!(
                lsp.command.is_some() || self.lsp.servers.contains_key(server_name),
                "language `{id}` references unknown language server `{server_name}`"
            );
            if let Some(command) = &lsp.command {
                anyhow::ensure!(
                    !command.trim().is_empty(),
                    "language `{id}` LSP command is empty"
                );
                if !explicit_servers.contains(server_name) {
                    self.lsp.servers.insert(
                        server_name.to_string(),
                        LanguageServerConfig {
                            command: command.clone(),
                            args: lsp.args.clone(),
                            language_id: String::new(),
                            file_extensions: Vec::new(),
                            filenames: Vec::new(),
                            documents: Vec::new(),
                            root_markers: lsp.root_markers.clone(),
                            env: lsp.env.clone(),
                            initialization_options: lsp.initialization_options.clone(),
                            settings: lsp.settings.clone(),
                            workspace_name: lsp.workspace_name.clone(),
                        },
                    );
                }
            }
            let server = self.lsp.servers.get_mut(server_name).ok_or_else(|| {
                anyhow::anyhow!(
                    "language `{id}` language server `{server_name}` was not configured"
                )
            })?;
            if server.documents.is_empty() {
                server.documents = server.documents();
            }
            let selector = LanguageDocumentConfig {
                language_id: id.clone(),
                file_extensions: language.extensions.clone(),
                filenames: language.filenames.clone(),
            };
            if let Some(existing) = server
                .documents
                .iter_mut()
                .find(|document| document.language_id == *id)
            {
                existing.file_extensions.extend(selector.file_extensions);
                existing.file_extensions.sort_unstable();
                existing.file_extensions.dedup();
                existing.filenames.extend(selector.filenames);
                existing.filenames.sort_unstable();
                existing.filenames.dedup();
            } else {
                server.documents.push(selector);
            }
        }
        Ok(())
    }
}

impl Config {
    /// Returns Red's platform configuration directory.
    ///
    /// `XDG_CONFIG_HOME` takes precedence; otherwise Red uses
    /// `$HOME/.config/red`.
    pub fn config_dir() -> PathBuf {
        crate::assets::config_dir()
    }

    /// Resolves a configuration-relative path.
    pub fn path(p: &str) -> PathBuf {
        Self::config_dir().join(p)
    }

    /// Strictly parses TOML, applies ordered override fragments, and deserializes it.
    ///
    /// Unlike [`Self::load_user_toml`], this constructor does not recover
    /// invalid individual fields. Each override is either a TOML document or a
    /// dotted `key=value` whose value is TOML, falling back to a plain string.
    pub fn from_toml_with_overrides(contents: &str, overrides: &[String]) -> anyhow::Result<Self> {
        let mut value: toml::Value = toml::from_str(contents)
            .map_err(|err| anyhow::anyhow!("failed to parse config.toml: {err}"))?;
        normalize_format_on_save_alias(&mut value);
        let mut config = deserialize_config(value)?;
        apply_strict_overrides(&mut config, overrides)?;
        Ok(config)
    }

    /// Loads recoverable user TOML and returns only its effective configuration.
    pub fn from_user_toml_with_overrides(
        contents: &str,
        overrides: &[String],
    ) -> anyhow::Result<Self> {
        Ok(Self::load_user_toml(contents, Path::new("<user config>"), overrides)?.config)
    }

    /// Loads a user file over embedded defaults with field-level recovery.
    ///
    /// A missing file is equivalent to an empty user layer. Unreadable or
    /// malformed whole files use the restricted fallback profile, while CLI
    /// overrides remain strict.
    pub fn load_user_file(path: &Path, overrides: &[String]) -> anyhow::Result<LoadedConfig> {
        match fs::read_to_string(path) {
            Ok(contents) => Self::load_user_toml(&contents, path, overrides),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Self::load_user_toml("", path, overrides)
            }
            Err(error) => {
                let mut loaded = safe_loaded_config(
                    path,
                    "CFG001",
                    format!("could not read the user configuration: {error}"),
                )?;
                apply_strict_overrides(&mut loaded.config, overrides)?;
                loaded.override_fragments = overrides.to_vec();
                Ok(loaded)
            }
        }
    }

    /// Applies recoverable user TOML and strict ordered CLI overrides.
    ///
    /// Unknown or independently invalid user fields become diagnostics and
    /// retain safe defaults. This function never rewrites `path`.
    pub fn load_user_toml(
        contents: &str,
        path: &Path,
        overrides: &[String],
    ) -> anyhow::Result<LoadedConfig> {
        let mut base_value = embedded_config_value()?;
        // Resolve model-specific viewport defaults after the user and CLI layers.
        // Leaving the options absent here preserves explicit false and zero.
        #[cfg(feature = "helix")]
        let vim_viewport = {
            let base = base_value
                .as_table_mut()
                .expect("bundled config is a table");
            (
                base.remove("wrap").and_then(|v| v.as_bool()),
                base.remove("scrolloff")
                    .and_then(|v| v.as_integer())
                    .and_then(|v| usize::try_from(v).ok()),
            )
        };
        let source = ConfigDiagnosticSource::UserFile(path.to_path_buf());
        let mut diagnostics = Vec::new();
        let mut disabled_plugins = HashSet::new();
        let mut disabled_permissions = HashSet::new();
        let mut disabled_servers = HashSet::new();
        let mut disable_agent = false;
        let mut disable_lsp = false;
        let mut validated_config = None;

        if !contents.trim().is_empty() {
            let mut user_value = match toml::from_str::<toml::Value>(contents) {
                Ok(value) => value,
                Err(error) => {
                    let mut loaded = safe_loaded_config(
                        path,
                        "CFG002",
                        "the user configuration contains malformed TOML".to_string(),
                    )?;
                    if let Some(span) = error.span() {
                        let (line, column) = line_column(contents, span.start);
                        loaded.diagnostics[0].span = Some(span);
                        loaded.diagnostics[0].line = Some(line);
                        loaded.diagnostics[0].column = Some(column);
                    }
                    apply_strict_overrides(&mut loaded.config, overrides)?;
                    loaded.override_fragments = overrides.to_vec();
                    return Ok(loaded);
                }
            };

            normalize_format_on_save_alias(&mut user_value);
            let table = user_value.as_table().ok_or_else(|| {
                anyhow::anyhow!("user config must contain a top-level TOML table")
            })?;
            validated_config = try_merge_valid_user_config(&base_value, &user_value);
            if validated_config.is_none() {
                for (key, value) in sorted_table_entries(table) {
                    let unit_path = vec![key.to_string()];
                    if !known_top_level_field(key) {
                        diagnostics.push(diagnostic_for_path(
                            contents,
                            source.clone(),
                            "CFG101",
                            ConfigDiagnosticSeverity::Warning,
                            &unit_path,
                            "unknown configuration field; it was ignored".to_string(),
                            "no setting was applied".to_string(),
                        ));
                        continue;
                    }

                    apply_user_value(
                        &mut base_value,
                        value.clone(),
                        &unit_path,
                        contents,
                        &source,
                        &mut diagnostics,
                        &mut disabled_plugins,
                        &mut disabled_permissions,
                        &mut disabled_servers,
                        &mut disable_agent,
                        &mut disable_lsp,
                    );
                }
            }
        }

        let mut config = match validated_config {
            Some(config) => config,
            None => deserialize_config(base_value)?,
        };
        for plugin in disabled_plugins {
            config.plugins.remove(&plugin);
        }
        for plugin in disabled_permissions {
            config.plugin_permissions.remove(&plugin);
        }
        for server in disabled_servers {
            config.lsp.servers.remove(&server);
        }
        if disable_agent {
            config.disable_ai = true;
            config.agent = AgentConfig::default();
            config.plugins.remove("agent");
        }
        if disable_lsp {
            config.lsp.enabled = false;
            config.lsp.servers.clear();
        }
        let config_dir = path.parent().unwrap_or_else(|| Path::new("."));
        let missing_plugins = config.missing_plugins(config_dir);
        for plugin in missing_plugins {
            config.plugins.remove(&plugin);
            diagnostics.push(diagnostic_for_path(
                contents,
                source.clone(),
                "CFG301",
                ConfigDiagnosticSeverity::Error,
                &["plugins".to_string(), plugin],
                "configured plugin could not be found".to_string(),
                "quarantined the affected plugin".to_string(),
            ));
        }
        apply_strict_overrides(&mut config, overrides)?;
        #[cfg(feature = "helix")]
        {
            let (wrap, scrolloff) = match config.editing_model {
                EditingModel::Helix => (Some(false), Some(5)),
                EditingModel::Vim => vim_viewport,
            };
            config.wrap = config.wrap.or(wrap);
            config.scrolloff = config.scrolloff.or(scrolloff);
        }
        config.apply_disabled_plugins();

        Ok(LoadedConfig {
            config,
            recovery: if diagnostics.is_empty() {
                ConfigRecovery::Clean
            } else {
                ConfigRecovery::Partial
            },
            diagnostics,
            source_path: path.to_path_buf(),
            source_text: contents.to_string(),
            override_fragments: overrides.to_vec(),
        })
    }

    /// Persists the selected theme without rewriting unrelated user settings.
    pub fn persist_theme(theme_name: &str) -> anyhow::Result<()> {
        Self::persist_appearance(
            &Self::path("config.toml"),
            Some(theme_name),
            None,
            None,
            None,
        )
    }

    /// Persists the status-line table without rewriting unrelated user configuration.
    pub fn persist_statusline(statusline: &StatuslineConfig) -> anyhow::Result<()> {
        Self::persist_statusline_at(&Self::path("config.toml"), statusline)
    }

    pub(crate) fn persist_statusline_at(
        path: &Path,
        statusline: &StatuslineConfig,
    ) -> anyhow::Result<()> {
        write_config_atomically(path, |contents| {
            update_statusline_config_contents(contents, statusline)
        })
    }

    /// Saves Copilot consent without replacing unrelated settings or a config symlink.
    pub(crate) fn persist_copilot_enabled(path: &Path, enabled: bool) -> anyhow::Result<()> {
        write_config_atomically(path, |contents| {
            update_copilot_config_contents(contents, enabled)
        })
    }

    pub(crate) fn persist_appearance(
        path: &Path,
        fixed_theme: Option<&str>,
        mode: Option<AppearanceMode>,
        light_theme: Option<&str>,
        dark_theme: Option<&str>,
    ) -> anyhow::Result<()> {
        write_config_atomically(path, |contents| {
            update_appearance_config(contents, fixed_theme, mode, light_theme, dark_theme)
        })
    }

    /// Resolves a plugin path or bundled-plugin specifier for runtime loading.
    pub fn resolve_plugin_path(configured_path: &str) -> String {
        let configured = PathBuf::from(configured_path);
        if configured.is_absolute() {
            return configured.to_string_lossy().into_owned();
        }

        if let Some(asset) = assets::resolve_plugin(configured_path, &Self::config_dir()) {
            return asset.plugin_specifier().unwrap_or_else(|_| {
                Self::path("plugins")
                    .join(configured_path)
                    .to_string_lossy()
                    .into_owned()
            });
        }

        Self::path("plugins")
            .join(configured_path)
            .to_string_lossy()
            .into_owned()
    }

    /// Returns enabled configured plugins that cannot be resolved.
    pub fn missing_plugins(&self, config_dir: &Path) -> Vec<String> {
        let mut missing = self
            .plugins
            .iter()
            .filter_map(|(name, configured_path)| {
                let configured = Path::new(configured_path);
                let available = if configured.is_absolute() {
                    configured.is_file()
                } else {
                    assets::resolve_plugin(configured_path, config_dir).is_some()
                };
                (!available).then(|| name.clone())
            })
            .collect::<Vec<_>>();
        missing.sort_unstable();
        missing
    }

    fn apply_disabled_plugins(&mut self) {
        let mut disabled = self
            .disabled_plugins
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        if self.disable_ai {
            disabled.push("agent");
        }
        for plugin in disabled {
            if let Some(path) = self.plugins.remove(plugin) {
                self.disabled_plugin_paths.insert(plugin.to_string(), path);
            }
        }
    }
}

fn embedded_config_value() -> anyhow::Result<toml::Value> {
    let value: toml::Value = toml::from_str(assets::DEFAULT_CONFIG)
        .map_err(|error| anyhow::anyhow!("failed to parse bundled default_config.toml: {error}"))?;
    deserialize_config(value.clone())
        .map_err(|error| anyhow::anyhow!("invalid bundled default_config.toml: {error}"))?;
    Ok(value)
}

fn deserialize_config(value: toml::Value) -> anyhow::Result<Config> {
    let mut config: Config = value
        .try_into()
        .map_err(|error| anyhow::anyhow!("failed to deserialize merged config: {error}"))?;
    config.apply_disabled_plugins();
    Ok(config)
}

/// Accepts ordinary valid settings together while preserving granular recovery.
///
/// Capability-bearing sections and dynamic entries retain their existing
/// field-by-field validation because their replacement and quarantine rules
/// cannot be expressed as a plain recursive table merge.
fn try_merge_valid_user_config(base: &toml::Value, user: &toml::Value) -> Option<Config> {
    let table = user.as_table()?;
    if table.keys().any(|key| {
        matches!(
            key.as_str(),
            "keys"
                | "plugins"
                | "plugin_permissions"
                | "plugin_config"
                | "agent"
                | "languages"
                | "matchit"
        )
    }) || table
        .get("lsp")
        .and_then(toml::Value::as_table)
        .is_some_and(|lsp| lsp.contains_key("servers"))
        || first_unknown_path(user, &[]).is_some()
    {
        return None;
    }

    let mut candidate = base.clone();
    Merge::Root.apply(&mut candidate, user.clone());
    deserialize_config(candidate).ok()
}

fn safe_loaded_config(path: &Path, code: &str, message: String) -> anyhow::Result<LoadedConfig> {
    let mut config = deserialize_config(embedded_config_value()?)?;
    config.theme = "red.json".to_string();
    config.log_file = None;
    config.plugins.clear();
    config.disabled_plugins.clear();
    config.plugin_permissions.clear();
    config.disable_ai = true;
    config.agent = AgentConfig::default();
    config.lsp.enabled = false;
    config.lsp.servers.clear();
    config.formatting.on_save = false;
    config.languages.clear();
    Ok(LoadedConfig {
        config,
        diagnostics: vec![ConfigDiagnostic {
            severity: ConfigDiagnosticSeverity::Error,
            code: code.to_string(),
            source: ConfigDiagnosticSource::UserFile(path.to_path_buf()),
            span: None,
            line: None,
            column: None,
            path: "<document>".to_string(),
            message,
            fallback: "started with the fail-closed embedded profile".to_string(),
        }],
        recovery: ConfigRecovery::WholeFileFallback,
        source_path: path.to_path_buf(),
        source_text: String::new(),
        override_fragments: Vec::new(),
    })
}

fn known_top_level_field(field: &str) -> bool {
    matches!(
        field,
        "keys"
            | "theme"
            | "appearance"
            | "calm_blood"
            | "cursor"
            | "revide"
            | "plugins"
            | "disabled_plugins"
            | "plugin_permissions"
            | "plugin_config"
            | "log_file"
            | "mouse_scroll_lines"
            | "scrolloff"
            | "wrap"
            | "markdown_tables"
            | "markdown_conceal"
            | "markdown_extended_marks"
            | "markdown_mermaid"
            | "markdown_frontmatter"
            | "markdown_math"
            | "markdown_images"
            | "markdown_image_max_height"
            | "markdown_link_split_focus"
            | "wrap_window_navigation"
            | "relative_line_numbers"
            | "breakindent"
            | "tabstop"
            | "shiftwidth"
            | "softtabstop"
            | "expandtab"
            | "smarttab"
            | "shiftround"
            | "copyindent"
            | "preserveindent"
            | "vartabstop"
            | "varsofttabstop"
            | "sidescroll"
            | "sidescrolloff"
            | "splash"
            | "show_whats_new"
            | "fetch_release_notes"
            | "updates"
            | "persist_inline_history"
            | "search"
            | "completion"
            | "signature_help"
            | "copilot"
            | "picker"
            | "statusline"
            | "key_hints"
            | "terminal"
            | "clipboard"
            | "lsp"
            | "formatting"
            | "filetypes"
            | "languages"
            | "commenting"
            | "matchit"
            | "editing_model"
            | "disable_ai"
            | "agent"
            | "diagnostics"
            | "show_diagnostics"
            | "window_borders_ascii"
    )
}

/// Merges a plugin's settings over Red's defaults for that plugin, so that one setting of
/// the user doesn't take away the others. Plugins can define any settings, so only those
/// that have a default can be checked.
fn apply_plugin_config_value(
    base: &mut toml::Value,
    value: toml::Value,
    path: &[String],
    contents: &str,
    source: &ConfigDiagnosticSource,
    diagnostics: &mut Vec<ConfigDiagnostic>,
) {
    let expected = match value_at_path(base, path) {
        Some(default) if !same_toml_kind(default, &value) => default.type_str(),
        None if path.len() == 1 && !value.is_table() => "table",
        Some(toml::Value::Table(_)) => {
            if let toml::Value::Table(table) = &value {
                for (key, child) in sorted_table_entries(table) {
                    let mut child_path = path.to_vec();
                    child_path.push(key.to_string());
                    apply_plugin_config_value(
                        base,
                        child.clone(),
                        &child_path,
                        contents,
                        source,
                        diagnostics,
                    );
                }
            }
            return;
        }
        _ => {
            merge_at_path(base, path, value);
            return;
        }
    };
    diagnostics.push(diagnostic_for_path(
        contents,
        source.clone(),
        "CFG102",
        ConfigDiagnosticSeverity::Error,
        path,
        format!("expected a {expected}, found a {}", value.type_str()),
        "kept the previous valid value".to_string(),
    ));
}

fn same_toml_kind(left: &toml::Value, right: &toml::Value) -> bool {
    let number = |value: &toml::Value| value.is_integer() || value.is_float();
    left.same_type(right) || (number(left) && number(right))
}

#[allow(clippy::too_many_arguments)]
fn apply_user_value(
    base: &mut toml::Value,
    value: toml::Value,
    path: &[String],
    contents: &str,
    source: &ConfigDiagnosticSource,
    diagnostics: &mut Vec<ConfigDiagnostic>,
    disabled_plugins: &mut HashSet<String>,
    disabled_permissions: &mut HashSet<String>,
    disabled_servers: &mut HashSet<String>,
    disable_agent: &mut bool,
    disable_lsp: &mut bool,
) {
    if !known_schema_path(path) {
        diagnostics.push(diagnostic_for_path(
            contents,
            source.clone(),
            "CFG101",
            ConfigDiagnosticSeverity::Warning,
            path,
            "unknown configuration field; it was ignored".to_string(),
            "no setting was applied".to_string(),
        ));
        return;
    }

    if path.first().is_some_and(|part| part == "keys") {
        apply_keymap_value(base, value, path, contents, source, diagnostics);
        return;
    }

    if path.first().is_some_and(|part| part == "plugin_config") {
        apply_plugin_config_value(base, value, path, contents, source, diagnostics);
        return;
    }

    let atomic_dynamic_entry = matches!(
        path,
        [first, _]
            if first == "plugins" || first == "plugin_permissions" || first == "languages"
    ) || matches!(path, [first, second, _] if first == "lsp" && second == "servers")
        || matches!(path, [first, second, _] if first == "matchit" && second == "languages");
    let agent_unit = path.first().is_some_and(|part| part == "agent");

    if let toml::Value::Table(table) = &value {
        if !atomic_dynamic_entry && !agent_unit {
            for (key, child) in sorted_table_entries(table) {
                let mut child_path = path.to_vec();
                child_path.push(key.to_string());
                apply_user_value(
                    base,
                    child.clone(),
                    &child_path,
                    contents,
                    source,
                    diagnostics,
                    disabled_plugins,
                    disabled_permissions,
                    disabled_servers,
                    disable_agent,
                    disable_lsp,
                );
            }
            return;
        }
    }

    let mut candidate = base.clone();
    merge_at_path(&mut candidate, path, value);
    match deserialize_config(candidate.clone()) {
        Ok(_) => *base = candidate,
        Err(error) => {
            let fallback = if matches!(path, [first, _] if first == "plugins") {
                disabled_plugins.insert(path[1].clone());
                "disabled the affected plugin"
            } else if matches!(path, [first, _] if first == "plugin_permissions") {
                disabled_permissions.insert(path[1].clone());
                "removed the affected plugin permission"
            } else if matches!(path, [first, second, _] if first == "lsp" && second == "servers") {
                disabled_servers.insert(path[2].clone());
                "disabled the affected language server"
            } else if matches!(path, [first, _] if first == "languages") {
                "ignored the affected language definition"
            } else if path.first().is_some_and(|part| part == "agent") {
                *disable_agent = true;
                "disabled agent support"
            } else if path.first().is_some_and(|part| part == "lsp") {
                *disable_lsp = true;
                "disabled LSP support"
            } else {
                "kept the previous valid value"
            };
            diagnostics.push(diagnostic_for_path(
                contents,
                source.clone(),
                "CFG102",
                ConfigDiagnosticSeverity::Error,
                path,
                sanitize_deserialize_error(&error),
                fallback.to_string(),
            ));
        }
    }
}

fn known_schema_path(path: &[String]) -> bool {
    let parts = path.iter().map(String::as_str).collect::<Vec<_>>();
    match parts.as_slice() {
        [field] => known_top_level_field(field),
        ["keys", ..] | ["plugin_config", ..] | ["revide", ..] => true,
        ["plugins", _] => true,
        ["plugin_permissions", _] | ["plugin_permissions", _, "process" | "inherit_env"] => true,
        ["agent", field] => matches!(
            *field,
            "adapter"
                | "command"
                | "args"
                | "env"
                | "flare_model"
                | "follow_tool_calls"
                | "native_codex"
                | "reduced_motion"
                | "auto_apply_inline_edits"
                | "allow_sensitive_paths"
                | "plugin_commands"
                | "enabled_mcp_servers"
                | "enabled_codex_features"
        ),
        ["agent", "env", _] => true,
        ["diagnostics", field] => matches!(*field, "gutter_signs" | "icon_style"),
        ["updates", field] => matches!(*field, "mode" | "language_tools"),
        ["appearance", field] => matches!(*field, "mode" | "light_theme" | "dark_theme"),
        ["cursor", field] => matches!(
            *field,
            "normal"
                | "insert"
                | "command"
                | "search"
                | "visual"
                | "visual_line"
                | "visual_block"
                | "waiting"
        ),
        ["search", field] => matches!(
            *field,
            "incsearch" | "hlsearch" | "wrapscan" | "ignorecase" | "smartcase"
        ),
        ["completion", field] => matches!(
            *field,
            "enabled"
                | "inline_mode"
                | "auto_trigger"
                | "min_prefix_length"
                | "debounce_ms"
                | "buffer_words"
                | "max_buffer_words"
        ),
        ["signature_help", field] => {
            matches!(
                *field,
                "auto_trigger" | "debounce_ms" | "show_documentation"
            )
        }
        ["copilot", field] => matches!(
            *field,
            "enabled" | "command" | "args" | "debounce_ms" | "max_file_bytes" | "excluded_patterns"
        ),
        ["picker", field] => matches!(*field, "input_position" | "tree_guides" | "icons"),
        ["picker", "icons", field] => matches!(*field, "style" | "color"),
        ["statusline", field] => matches!(*field, "left" | "right" | "icons"),
        ["statusline", "icons", field] => matches!(*field, "style" | "color"),
        ["key_hints", field] => matches!(*field, "enabled" | "delay_ms"),
        ["terminal", field] => matches!(*field, "prefix" | "shell" | "scrollback_lines"),
        ["clipboard", field] => {
            matches!(
                *field,
                "enabled"
                    | "sync_on_yank"
                    | "copy_on_select"
                    | "sync_on_paste"
                    | "backend"
                    | "max_bytes"
            )
        }
        ["lsp", field] => matches!(*field, "enabled" | "format_on_save" | "servers"),
        ["formatting", field] => matches!(
            *field,
            "on_paste"
                | "on_save"
                | "trim_trailing_whitespace"
                | "trim_trailing_whitespace_exclude"
                | "provider"
        ),
        ["lsp", "servers", _] => true,
        ["lsp", "servers", _, field] => matches!(
            *field,
            "command"
                | "args"
                | "language_id"
                | "file_extensions"
                | "filenames"
                | "documents"
                | "root_markers"
                | "env"
                | "initialization_options"
                | "settings"
                | "workspace_name"
        ),
        ["lsp", "servers", _, "env", _]
        | ["lsp", "servers", _, "initialization_options", ..]
        | ["lsp", "servers", _, "settings", ..] => true,
        ["filetypes", "modelines" | "rules" | "preferences"] | ["filetypes", "preferences", _] => {
            true
        }
        ["languages", _] => true,
        ["languages", _, field] => matches!(
            *field,
            "extensions"
                | "filenames"
                | "aliases"
                | "shebangs"
                | "comment"
                | "text_width"
                | "indent_width"
                | "tabstop"
                | "shiftwidth"
                | "softtabstop"
                | "expandtab"
                | "smarttab"
                | "shiftround"
                | "copyindent"
                | "preserveindent"
                | "vartabstop"
                | "varsofttabstop"
                | "grammar"
                | "lsp"
                | "formatter"
        ),
        ["languages", _, "grammar", field] => matches!(
            *field,
            "builtin"
                | "path"
                | "symbol"
                | "highlights"
                | "textobjects"
                | "indents"
                | "injections"
                | "trusted"
                | "targets"
        ),
        ["languages", _, "grammar", "targets", _] => true,
        ["languages", _, "grammar", "targets", _, field] => {
            matches!(*field, "path" | "url" | "sha256")
        }
        ["languages", _, "lsp", field] => matches!(
            *field,
            "server"
                | "command"
                | "args"
                | "root_markers"
                | "env"
                | "initialization_options"
                | "settings"
                | "workspace_name"
        ),
        ["languages", _, "lsp", "env", _]
        | ["languages", _, "lsp", "initialization_options", ..]
        | ["languages", _, "lsp", "settings", ..] => true,
        ["languages", _, "formatter", field] => {
            matches!(*field, "name" | "command" | "args" | "root_markers" | "env")
        }
        ["languages", _, "formatter", "env", _] => true,
        ["commenting", field] => matches!(
            *field,
            "text_width"
                | "auto_wrap"
                | "continue_on_enter"
                | "continue_on_open_line"
                | "languages"
        ),
        ["commenting", "languages", _] => true,
        ["matchit", field] => matches!(*field, "enabled" | "pairs" | "languages"),
        ["matchit", "languages", _] | ["matchit", "languages", _, "groups"] => true,
        _ => false,
    }
}

fn apply_keymap_value(
    base: &mut toml::Value,
    value: toml::Value,
    path: &[String],
    contents: &str,
    source: &ConfigDiagnosticSource,
    diagnostics: &mut Vec<ConfigDiagnostic>,
) {
    if path.len() < 3 {
        if let toml::Value::Table(table) = value {
            for (key, child) in sorted_table_entries(&table) {
                let mut child_path = path.to_vec();
                child_path.push(key.to_string());
                apply_keymap_value(
                    base,
                    child.clone(),
                    &child_path,
                    contents,
                    source,
                    diagnostics,
                );
            }
        } else {
            diagnostics.push(diagnostic_for_path(
                contents,
                source.clone(),
                "CFG201",
                ConfigDiagnosticSeverity::Error,
                path,
                "keymap groups must be TOML tables".to_string(),
                "kept the embedded keymap".to_string(),
            ));
        }
        return;
    }

    if let Ok(action) = value.clone().try_into::<KeyAction>() {
        let mut candidate = base.clone();
        let merged = merge_key_action_at_path(&mut candidate, path, value, action);
        if merged && deserialize_config(candidate.clone()).is_ok() {
            *base = candidate;
            return;
        }
    } else if value.is_table() {
        // Merge what is left as one group, because the base can have a single
        // action here, which has no place for the keys of a group.
        if let Some(valid) = valid_key_actions(value, path, contents, source, diagnostics) {
            apply_keymap_value(base, valid, path, contents, source, diagnostics);
        }
        return;
    }

    diagnostics.push(invalid_key_action(path, contents, source));
}

/// Reports every invalid action in `value` and returns what is left of it, if anything.
fn valid_key_actions(
    value: toml::Value,
    path: &[String],
    contents: &str,
    source: &ConfigDiagnosticSource,
    diagnostics: &mut Vec<ConfigDiagnostic>,
) -> Option<toml::Value> {
    if value.clone().try_into::<KeyAction>().is_ok() {
        return Some(value);
    }
    let toml::Value::Table(table) = value else {
        diagnostics.push(invalid_key_action(path, contents, source));
        return None;
    };
    let mut valid = toml::map::Map::new();
    for (key, child) in sorted_table_entries(&table) {
        let mut child_path = path.to_vec();
        child_path.push(key.to_string());
        if let Some(child) =
            valid_key_actions(child.clone(), &child_path, contents, source, diagnostics)
        {
            valid.insert(key.to_string(), child);
        }
    }
    (!valid.is_empty()).then_some(toml::Value::Table(valid))
}

fn invalid_key_action(
    path: &[String],
    contents: &str,
    source: &ConfigDiagnosticSource,
) -> ConfigDiagnostic {
    diagnostic_for_path(
        contents,
        source.clone(),
        "CFG201",
        ConfigDiagnosticSeverity::Error,
        path,
        "invalid key action".to_string(),
        "kept the previous valid binding".to_string(),
    )
}

fn merge_key_action_at_path(
    base: &mut toml::Value,
    path: &[String],
    value: toml::Value,
    action: KeyAction,
) -> bool {
    let Some(existing) = value_at_path(base, path).cloned() else {
        merge_at_path(base, path, value);
        return true;
    };
    let existing_action = existing.clone().try_into::<KeyAction>().ok();
    match (existing_action, action) {
        (Some(KeyAction::Nested(_)), KeyAction::Nested(_)) => {
            let mut merged = existing;
            Merge::Actions.apply(&mut merged, value);
            merge_at_path(base, path, merged);
        }
        _ => merge_at_path(base, path, value),
    }
    true
}

fn merge_at_path(base: &mut toml::Value, path: &[String], value: toml::Value) {
    let mut current = base;
    for part in &path[..path.len().saturating_sub(1)] {
        let table = current
            .as_table_mut()
            .expect("configuration paths always traverse tables");
        current = table
            .entry(part.clone())
            .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
    }
    if let Some(last) = path.last() {
        current
            .as_table_mut()
            .expect("configuration parent is always a table")
            .insert(last.clone(), value);
    }
}

fn value_at_path<'a>(value: &'a toml::Value, path: &[String]) -> Option<&'a toml::Value> {
    path.iter()
        .try_fold(value, |current, part| current.as_table()?.get(part))
}

/// Resolves the legacy spelling within one layer before higher-priority layers merge.
/// Keep the original field so invalid legacy values retain their source diagnostics.
fn normalize_format_on_save_alias(value: &mut toml::Value) {
    let Some(on_save) = value
        .get("lsp")
        .and_then(|lsp| lsp.get("format_on_save"))
        .and_then(toml::Value::as_bool)
    else {
        return;
    };
    let Some(table) = value.as_table_mut() else {
        return;
    };
    let formatting = table
        .entry("formatting")
        .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
    if let Some(formatting) = formatting.as_table_mut() {
        formatting
            .entry("on_save")
            .or_insert(toml::Value::Boolean(on_save));
    }
}

fn apply_strict_overrides(config: &mut Config, overrides: &[String]) -> anyhow::Result<()> {
    if overrides.is_empty() {
        return Ok(());
    }
    let mut value = toml::Value::try_from(&*config)?;
    let mut allowed_servers = config.lsp.servers.keys().cloned().collect::<HashSet<_>>();
    for (index, raw) in overrides.iter().enumerate() {
        let mut override_value = config_override::parse_config_override(raw).map_err(|error| {
            anyhow::anyhow!(
                "invalid config override #{} (-c/--config {}): {error}",
                index + 1,
                config_override::quote_flag(raw)
            )
        })?;
        if let Some(path) = config_override::unknown_override_path(&override_value) {
            let rendered = render_path(&path);
            let hint = config_override::suggest_config_key(&rendered)
                .map(|key| format!("; did you mean '{key}'?"))
                .unwrap_or_default();
            anyhow::bail!(
                "invalid config override #{} (-c/--config {}): unknown key '{rendered}'{hint}",
                index + 1,
                config_override::quote_flag(raw)
            );
        }
        let key_label = config_override::override_key_label(&override_value);
        if let Some(servers) = override_value
            .get("lsp")
            .and_then(|lsp| lsp.get("servers"))
            .and_then(toml::Value::as_table)
        {
            allowed_servers.extend(servers.keys().cloned());
        }
        normalize_format_on_save_alias(&mut override_value);
        Merge::Root.apply(&mut value, override_value);
        *config = deserialize_config(value.clone()).map_err(|error| {
            anyhow::anyhow!(
                "invalid config override #{} (-c/--config {}): value does not match the expected type for {key_label}: {}",
                index + 1,
                config_override::quote_flag(raw),
                config_override::type_error_detail(&error)
            )
        })?;
        config
            .lsp
            .servers
            .retain(|server, _| allowed_servers.contains(server));
        value = toml::Value::try_from(&*config)?;
    }
    Ok(())
}

fn first_unknown_path(value: &toml::Value, path: &[String]) -> Option<Vec<String>> {
    if !path.is_empty() && !known_schema_path(path) {
        return Some(path.to_vec());
    }
    let opaque = matches!(
        path,
        [first, ..] if first == "keys" || first == "plugin_config"
    ) || matches!(path, [first, _] if first == "plugins" || first == "plugin_permissions")
        || matches!(path, [first, second, _] if first == "lsp" && second == "servers")
        || matches!(path, [first, second, _] if first == "matchit" && second == "languages")
        || matches!(path, [first] if first == "agent");
    if opaque {
        return None;
    }
    value.as_table().and_then(|table| {
        sorted_table_entries(table)
            .into_iter()
            .find_map(|(key, child)| {
                let mut child_path = path.to_vec();
                child_path.push(key.to_string());
                first_unknown_path(child, &child_path)
            })
    })
}

#[derive(Clone, Copy)]
enum Merge {
    Root,
    Settings,
    Bindings,
    Actions,
}

impl Merge {
    fn apply(self, base: &mut toml::Value, value: toml::Value) {
        match (base, value) {
            (toml::Value::Table(base), toml::Value::Table(table)) => {
                for (key, child) in table {
                    if let Some(existing) = base.get_mut(&key) {
                        if let Some(mode) = self.descend(&key, existing, &child) {
                            mode.apply(existing, child);
                        } else {
                            *existing = child;
                        }
                    } else {
                        base.insert(key, child);
                    }
                }
            }
            (base, value) => *base = value,
        }
    }

    /// A binding is replaced as a unit except when both sides are
    /// nested maps. Settings above a binding still merge as TOML tables.
    fn descend(self, key: &str, old: &toml::Value, new: &toml::Value) -> Option<Self> {
        match self {
            Self::Root if key == "keys" => Self::Bindings.descend(key, old, new),
            Self::Root | Self::Settings => Some(Self::Settings),
            Self::Bindings | Self::Actions => match new.clone().try_into::<KeyAction>() {
                Ok(KeyAction::Nested(_))
                    if matches!(
                        old.clone().try_into::<KeyAction>(),
                        Ok(KeyAction::Nested(_))
                    ) =>
                {
                    Some(Self::Actions)
                }
                Err(_) if matches!(self, Self::Bindings) => Some(Self::Bindings),
                _ => None,
            },
        }
    }
}

fn sorted_table_entries(table: &toml::map::Map<String, toml::Value>) -> Vec<(&str, &toml::Value)> {
    let mut entries = table
        .iter()
        .map(|(key, value)| (key.as_str(), value))
        .collect::<Vec<_>>();
    entries.sort_unstable_by_key(|(key, _)| *key);
    entries
}

fn diagnostic_for_path(
    contents: &str,
    source: ConfigDiagnosticSource,
    code: &str,
    severity: ConfigDiagnosticSeverity,
    path: &[String],
    message: String,
    fallback: String,
) -> ConfigDiagnostic {
    let span = find_path_span(contents, path);
    let (line, column) = span
        .as_ref()
        .map(|span| line_column(contents, span.start))
        .unzip();
    ConfigDiagnostic {
        severity,
        code: code.to_string(),
        source,
        span,
        line,
        column,
        path: render_path(path),
        message,
        fallback,
    }
}

fn find_path_span(contents: &str, path: &[String]) -> Option<Range<usize>> {
    let mut table_path = Vec::new();
    let mut offset = 0;
    for line in contents.split_inclusive('\n') {
        let leading = line.len() - line.trim_start().len();
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            let brackets = if trimmed.starts_with("[[") { 2 } else { 1 };
            let closing = if brackets == 2 { "]]" } else { "]" };
            if let Some(inner) = trimmed
                .strip_prefix(&"[".repeat(brackets))
                .and_then(|value| value.strip_suffix(closing))
            {
                let segments = parse_dotted_key(inner);
                table_path = segments
                    .iter()
                    .map(|segment| segment.value.clone())
                    .collect();
                if table_path == path {
                    let segment = segments.last()?;
                    let start = offset + leading + brackets + segment.span.start;
                    return Some(start..start + segment.span.len());
                }
            }
            offset += line.len();
            continue;
        }

        if let Some(equals) = find_unquoted(trimmed, '=') {
            let key = &trimmed[..equals];
            let segments = parse_dotted_key(key.trim());
            let mut assignment_path = table_path.clone();
            assignment_path.extend(segments.iter().map(|segment| segment.value.clone()));
            if assignment_path == path {
                let segment = segments.last()?;
                let key_leading = key.len() - key.trim_start().len();
                let start = offset + leading + key_leading + segment.span.start;
                return Some(start..start + segment.span.len());
            }
            if path.starts_with(&assignment_path) {
                let remaining = &path[assignment_path.len()..];
                if let Some(target) = remaining.last() {
                    let value = &trimmed[equals + 1..];
                    if let Some(relative) = find_toml_key(value, target) {
                        let start = offset + leading + equals + 1 + relative.start;
                        return Some(start..offset + leading + equals + 1 + relative.end);
                    }
                }
            }
        }
        offset += line.len();
    }
    None
}

#[derive(Debug)]
struct SourceKey {
    value: String,
    span: Range<usize>,
}

fn parse_dotted_key(input: &str) -> Vec<SourceKey> {
    let mut keys = Vec::new();
    let mut start = 0;
    let mut quote = None;
    let mut escaped = false;
    for (index, character) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' && quote == Some('"') {
            escaped = true;
            continue;
        }
        if matches!(character, '"' | '\'') {
            if quote == Some(character) {
                quote = None;
            } else if quote.is_none() {
                quote = Some(character);
            }
            continue;
        }
        if character == '.' && quote.is_none() {
            push_source_key(&mut keys, input, start, index);
            start = index + 1;
        }
    }
    push_source_key(&mut keys, input, start, input.len());
    keys
}

fn push_source_key(keys: &mut Vec<SourceKey>, input: &str, start: usize, end: usize) {
    let raw = &input[start..end];
    let leading = raw.len() - raw.trim_start().len();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    let value = if (trimmed.starts_with('"') && trimmed.ends_with('"'))
        || (trimmed.starts_with('\'') && trimmed.ends_with('\''))
    {
        toml::from_str::<toml::Value>(&format!("key = {trimmed}"))
            .ok()
            .and_then(|value| value.get("key")?.as_str().map(str::to_string))
            .unwrap_or_else(|| trimmed[1..trimmed.len() - 1].to_string())
    } else {
        trimmed.to_string()
    };
    let span_start = start + leading;
    keys.push(SourceKey {
        value,
        span: span_start..span_start + trimmed.len(),
    });
}

fn find_unquoted(input: &str, needle: char) -> Option<usize> {
    let mut quote = None;
    let mut escaped = false;
    for (index, character) in input.char_indices() {
        if escaped {
            escaped = false;
        } else if character == '\\' && quote == Some('"') {
            escaped = true;
        } else if matches!(character, '"' | '\'') {
            quote = if quote == Some(character) {
                None
            } else if quote.is_none() {
                Some(character)
            } else {
                quote
            };
        } else if character == needle && quote.is_none() {
            return Some(index);
        }
    }
    None
}

fn find_toml_key(input: &str, target: &str) -> Option<Range<usize>> {
    parse_dotted_key(input)
        .into_iter()
        .find(|key| key.value == target)
        .map(|key| key.span)
        .or_else(|| {
            let quoted = format!("\"{}\"", target.replace('"', "\\\""));
            input.find(&quoted).map(|start| start..start + quoted.len())
        })
}

fn line_column(contents: &str, offset: usize) -> (usize, usize) {
    let prefix = &contents[..offset.min(contents.len())];
    let line = prefix.bytes().filter(|byte| *byte == b'\n').count() + 1;
    let column = prefix.rsplit('\n').next().map(str::len).unwrap_or_default() + 1;
    (line, column)
}

fn render_path(path: &[String]) -> String {
    let mut rendered = String::new();
    for (index, part) in path.iter().enumerate() {
        let dynamic = match path.first().map(String::as_str) {
            Some("keys") => index >= 2,
            Some("plugins" | "plugin_permissions" | "plugin_config") => index >= 1,
            Some("lsp") if path.get(1).is_some_and(|part| part == "servers") => index >= 2,
            Some("commenting") if path.get(1).is_some_and(|part| part == "languages") => index >= 2,
            Some("matchit") if path.get(1).is_some_and(|part| part == "languages") => index >= 2,
            _ => false,
        };
        if index == 0 && is_identifier(part) {
            rendered.push_str(part);
        } else if is_identifier(part) && !dynamic {
            rendered.push('.');
            rendered.push_str(part);
        } else {
            rendered.push_str("[\"");
            rendered.push_str(&part.replace('\\', "\\\\").replace('"', "\\\""));
            rendered.push_str("\"]");
        }
    }
    rendered
}

fn is_identifier(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn sanitize_deserialize_error(_error: &anyhow::Error) -> String {
    "value does not match the expected configuration type".to_string()
}

fn parse_config_for_update(contents: &str) -> anyhow::Result<toml_edit::DocumentMut> {
    use anyhow::Context;
    contents.parse().context("could not update config.toml")
}

fn update_statusline_config_contents(
    contents: &str,
    statusline: &StatuslineConfig,
) -> anyhow::Result<String> {
    let mut document = parse_config_for_update(contents)?;
    let mut layout = toml_edit::ser::to_document(statusline)?;
    // Comments belong to the table's header and keys, so change only the values.
    if let Some(table) = document
        .get_mut("statusline")
        .and_then(toml_edit::Item::as_inline_table_mut)
    {
        for (key, item) in std::mem::take(layout.as_table_mut()) {
            if let Ok(value) = item.into_value() {
                table.insert(&key, value);
            }
        }
        return Ok(document.to_string());
    }
    if let Some(table) = document
        .get_mut("statusline")
        .and_then(toml_edit::Item::as_table_mut)
    {
        if !table.is_dotted() && !table.contains_key("icons") {
            // Keep the editable [statusline.icons] subsection in the saved file.
            table["icons"] = toml_edit::table();
        }
        table.set_implicit(false);
        for (key, item) in std::mem::take(layout.as_table_mut()) {
            set_toml_value(table, &key, item);
        }
        return Ok(document.to_string());
    }
    let icons = std::mem::take(&mut layout["icons"])
        .into_table()
        .map_err(|_| anyhow::anyhow!("invalid statusline icons"))?;
    layout["icons"] = toml_edit::Item::Table(icons);
    // A new key too, since the old one can have a comment that a table header can't hold.
    document.remove("statusline");
    document["statusline"] = layout.into_item();
    Ok(document.to_string())
}

/// Sets a value and keeps the comments around the one that it replaces.
fn set_toml_value(table: &mut toml_edit::Table, key: &str, item: toml_edit::Item) {
    let item = match (table.get_mut(key), item) {
        (Some(toml_edit::Item::Table(old)), toml_edit::Item::Table(new)) => {
            for (key, item) in new {
                set_toml_value(old, &key, item);
            }
            return;
        }
        (Some(toml_edit::Item::Table(old)), toml_edit::Item::Value(new))
            if new.is_inline_table() =>
        {
            let toml_edit::Value::InlineTable(new) = new else {
                unreachable!("checked above");
            };
            for (key, value) in new {
                set_toml_value(old, &key, toml_edit::Item::Value(value));
            }
            return;
        }
        (Some(toml_edit::Item::Value(old)), toml_edit::Item::Value(mut new)) => {
            *new.decor_mut() = old.decor().clone();
            *old = new;
            return;
        }
        (_, item) => item,
    };
    table.insert(key, item);
}

/// Update a user settings file while holding Red's lock on the resolved target.
pub fn write_config_atomically(
    path: &Path,
    update: impl FnOnce(&str) -> anyhow::Result<String>,
) -> anyhow::Result<()> {
    use std::io::Write;

    let target = match fs::symlink_metadata(path) {
        Ok(_) if path.is_dir() => anyhow::bail!("config path is a directory"),
        Ok(_) => fs::canonicalize(path)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => path.to_path_buf(),
        Err(error) => return Err(error.into()),
    };
    let parent = target
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    // The lock name stays stable across atomic replacement. Holding a
    // handle to the target through persist prevents replacement on Windows.
    let mut lock_name = std::ffi::OsString::from(".");
    lock_name.push(
        target
            .file_name()
            .ok_or_else(|| anyhow::anyhow!("missing config file name"))?,
    );
    lock_name.push(".red-lock");
    let _lock = crate::private_storage::WorkspaceLock::try_acquire(&parent.join(lock_name))?
        .ok_or_else(|| anyhow::anyhow!("{} is being updated, try again", path.display()))?;
    let (contents, permissions) = match fs::File::open(&target) {
        Ok(file) => {
            let permissions = file.metadata()?.permissions();
            (std::io::read_to_string(file)?, Some(permissions))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (String::new(), None),
        Err(error) => return Err(error.into()),
    };
    let mut updated = update(&contents)?;
    if contents.contains("\r\n")
        && contents
            .split_inclusive('\n')
            .all(|line| !line.ends_with('\n') || line.ends_with("\r\n"))
    {
        updated = updated.replace('\n', "\r\n");
    }
    if updated == contents {
        return Ok(());
    }
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(updated.as_bytes())?;
    if let Some(permissions) = permissions {
        // Honor write access to the file itself as well as its directory.
        fs::OpenOptions::new().write(true).open(&target)?;
        temporary.as_file().set_permissions(permissions)?;
        // External editors don't share Red's lock. Check again before
        // publishing so we don't overwrite edits made during the callback.
        anyhow::ensure!(
            fs::canonicalize(path)? == target && fs::read_to_string(&target)? == contents,
            "{} changed during the update, try again",
            path.display()
        );
        temporary.persist(&target)?;
    } else {
        temporary.persist_noclobber(&target)?;
    }
    Ok(())
}

/// Set a TOML field while preserving the existing key and value decoration.
pub fn set_config_value(
    table: &mut dyn toml_edit::TableLike,
    key: &str,
    new_value: impl Into<toml_edit::Value>,
) -> anyhow::Result<()> {
    use anyhow::Context;
    use toml_edit::Item;
    let mut replacement = new_value.into();
    if let Some(item) = table.get_mut(key) {
        let value = item
            .as_value_mut()
            .with_context(|| format!("{key} is not a value"))?;
        *replacement.decor_mut() = value.decor().clone();
        *value = replacement;
    } else {
        table.insert(key, Item::Value(replacement));
    }
    Ok(())
}

fn update_appearance_config(
    contents: &str,
    fixed_theme: Option<&str>,
    mode: Option<AppearanceMode>,
    light_theme: Option<&str>,
    dark_theme: Option<&str>,
) -> anyhow::Result<String> {
    use anyhow::Context;
    use toml_edit::{Item, Table};

    let mut document = parse_config_for_update(contents)?;
    if let Some(theme) = fixed_theme {
        set_config_value(document.as_table_mut(), "theme", theme)?;
    }
    if mode.is_some() || light_theme.is_some() || dark_theme.is_some() {
        if !document.contains_key("appearance") {
            document["appearance"] = Item::Table(Table::new());
        }
        let appearance = document["appearance"]
            .as_table_like_mut()
            .context("appearance is not a table")?;
        if let Some(mode) = mode {
            set_config_value(
                appearance,
                "mode",
                match mode {
                    AppearanceMode::Fixed => "fixed",
                    AppearanceMode::Terminal => "terminal",
                },
            )?;
        }
        if let Some(theme) = light_theme {
            set_config_value(appearance, "light_theme", theme)?;
        }
        if let Some(theme) = dark_theme {
            set_config_value(appearance, "dark_theme", theme)?;
        }
    }
    Ok(document.to_string())
}

fn update_copilot_config_contents(contents: &str, enabled: bool) -> anyhow::Result<String> {
    use anyhow::Context;
    use toml_edit::{Item, Table};

    let mut document = parse_config_for_update(contents)?;
    if !document.contains_key("copilot") {
        document["copilot"] = Item::Table(Table::new());
    }
    let table = document["copilot"]
        .as_table_like_mut()
        .context("could not update config.toml: copilot is not a table")?;
    set_config_value(table, "enabled", enabled)
        .context("could not update config.toml: copilot.enabled is not a value")?;
    Ok(document.to_string())
}

/// Serde default helper for options that are enabled by default.
pub fn default_true() -> bool {
    true
}

/// Serde default helper for options that are disabled by default.
pub fn default_false() -> bool {
    false
}

#[cfg(test)]
mod test {
    use crate::lsp::config::document;
    use crate::{
        action::{Action, SearchDirection},
        editing::Mode,
    };
    use serde_json::json;

    use super::*;

    const LEGACY_CONFIG: &str = include_str!("../tests/fixtures/legacy_config.toml");

    #[test]
    fn completion_modes_preserve_defaults_and_allow_copilot_only() {
        let defaults = Config::from_user_toml_with_overrides("", &[]).unwrap();
        assert!(defaults.completion.enabled);
        assert_eq!(
            defaults.completion.inline_mode,
            InlineCompletionMode::PopupFirst
        );
        let config = Config::from_user_toml_with_overrides(
            "[completion]\nenabled = false\ninline_mode = 'coordinated'\n[copilot]\nenabled = true\n",
            &[],
        ).unwrap();
        assert!(!config.completion.enabled);
        assert!(config.completion.auto_trigger);
        assert!(config.copilot.enabled);
        assert_eq!(
            config.completion.inline_mode,
            InlineCompletionMode::Coordinated
        );
        assert!(toml::from_str::<CompletionConfig>("inline_mode = 'unknown'").is_err());
        let legacy: CompletionConfig = toml::from_str("auto_trigger = false").unwrap();
        assert!(legacy.enabled);
        assert_eq!(legacy.inline_mode, InlineCompletionMode::PopupFirst);
    }

    #[test]
    fn legacy_config_recovers_key_actions_and_reports_ignored_settings() {
        let loaded =
            Config::load_user_toml(LEGACY_CONFIG, Path::new("/tmp/config.toml"), &[]).unwrap();

        assert_eq!(
            loaded.config.keys.normal.get("/"),
            Some(&KeyAction::Single(Action::EnterMode(
                crate::editing::Mode::Search
            )))
        );
        let leader = loaded.config.keys.normal.get(" ").unwrap();
        let KeyAction::Nested(leader) = leader else {
            panic!("leader binding must remain a chord");
        };
        assert_eq!(
            leader.get("c"),
            Some(&KeyAction::Single(Action::PluginCommand(
                "codex.open".to_string()
            )))
        );
        assert!(loaded
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "CFG101" && diagnostic.path == "commands"));
        assert!(["buffer_picker", "fidget", "neotree", "codex"]
            .iter()
            .all(|plugin| !loaded.config.plugins.contains_key(*plugin)));
    }

    #[test]
    fn legacy_window_keymap_preserves_focus_and_inherits_edge_movement() {
        let loaded =
            Config::load_user_toml(LEGACY_CONFIG, Path::new("/tmp/config.toml"), &[]).unwrap();
        let Some(KeyAction::Nested(ctrl_w)) = loaded.config.keys.normal.get("Ctrl-w") else {
            panic!("legacy window bindings should remain a keymap prefix");
        };

        for (key, action) in [
            ("h", Action::MoveWindowLeft),
            ("j", Action::MoveWindowDown),
            ("k", Action::MoveWindowUp),
            ("l", Action::MoveWindowRight),
            ("H", Action::MoveWindowToLeft),
            ("J", Action::MoveWindowToBottom),
            ("K", Action::MoveWindowToTop),
            ("L", Action::MoveWindowToRight),
        ] {
            assert_eq!(ctrl_w.get(key), Some(&KeyAction::Single(action)));
        }
    }

    #[test]
    fn independent_invalid_values_do_not_hide_valid_siblings() {
        let loaded = Config::load_user_toml(
            r#"
mouse_scroll_lines = "many"
scrolloff = "near"
wrap = "yes"

[keys.normal]
"j" = "MoveScreenLineDown"
"x" = "NotAnAction"
"#,
            Path::new("/tmp/config.toml"),
            &[],
        )
        .unwrap();

        assert!(loaded.diagnostics.len() >= 4);
        assert_eq!(
            loaded.config.keys.normal.get("j"),
            Some(&KeyAction::Single(Action::MoveScreenLineDown))
        );
        assert_ne!(
            loaded.config.keys.normal.get("x"),
            Some(&KeyAction::Single(Action::MoveScreenLineDown))
        );
    }

    #[test]
    fn a_mistake_in_a_key_group_keeps_its_valid_actions() {
        let load = |keys: &str| {
            let contents = format!("[keys.normal]\n{keys}\n");
            Config::load_user_toml(&contents, Path::new("/tmp/config.toml"), &[]).unwrap()
        };
        let up = KeyAction::Single(Action::MoveUp);
        let group = |keys: &[&str]| {
            let keys = keys.iter().map(|key| (key.to_string(), up.clone()));
            Some(KeyAction::Nested(keys.collect()))
        };
        let defaults = load("").config.keys.normal;

        // The defaults bind `j` to one action and don't bind `Q`.
        assert_eq!(
            defaults.get("j"),
            Some(&KeyAction::Single(Action::MoveDown))
        );
        for key in ["j", "Q"] {
            for (value, expected, mistakes) in [
                (
                    r#"{ a = "MoveUp", b = "Nope" }"#,
                    group(&["a"]),
                    vec![r#"["b"]"#],
                ),
                (
                    r#"{ a = "MoveUp", b = ["MoveUp", "Nope"], c = "MoveUp" }"#,
                    group(&["a", "c"]),
                    vec![r#"["b"]"#],
                ),
                (
                    r#"{ a = { c = "MoveUp", d = "Nope" }, b = 1.5 }"#,
                    Some(KeyAction::Nested(HashMap::from([(
                        "a".to_string(),
                        group(&["c"]).unwrap(),
                    )]))),
                    vec![r#"["a"]["d"]"#, r#"["b"]"#],
                ),
                // Nothing in the group is usable, so the key keeps its default.
                (
                    r#"{ a = "Nope", b = { c = "Nope" } }"#,
                    defaults.get(key).cloned(),
                    vec![r#"["a"]"#, r#"["b"]["c"]"#],
                ),
            ] {
                let loaded = load(&format!("{key} = {value}"));
                assert_eq!(
                    loaded.config.keys.normal.get(key),
                    expected.as_ref(),
                    "{value}"
                );
                let paths: Vec<_> = loaded.diagnostics.iter().map(|d| d.path.clone()).collect();
                let mistakes: Vec<_> = mistakes
                    .iter()
                    .map(|path| format!(r#"keys.normal["{key}"]{path}"#))
                    .collect();
                assert_eq!(paths, mistakes, "{value}");
            }
        }

        // A default group keeps the actions that the user's group doesn't name.
        let loaded = load(r#""Ctrl-w" = { a = "MoveUp", j = "Nope" }"#);
        let Some(KeyAction::Nested(expected)) = defaults.get("Ctrl-w") else {
            panic!("Ctrl-w is a default group");
        };
        let mut expected = expected.clone();
        expected.insert("a".to_string(), up);
        assert_eq!(
            loaded.config.keys.normal.get("Ctrl-w"),
            Some(&KeyAction::Nested(expected))
        );
        assert_eq!(loaded.diagnostics.len(), 1);
    }

    #[test]
    fn valid_configuration_sections_merge_once_without_losing_defaults_or_overrides() {
        let loaded = Config::load_user_toml(
            r#"
scrolloff = 4
wrap = false

[search]
ignorecase = true
smartcase = false

[completion]
enabled = true
auto_trigger = false
max_buffer_words = 2048

[formatting]
on_save = false

[key_hints]
enabled = false
delay_ms = 75
"#,
            Path::new("/tmp/config.toml"),
            &["completion.max_buffer_words = 4096".to_string()],
        )
        .unwrap();

        assert!(loaded.is_clean());
        assert_eq!(loaded.config.scrolloff, Some(4));
        assert_eq!(loaded.config.wrap, Some(false));
        assert!(loaded.config.search.ignorecase);
        assert!(!loaded.config.search.smartcase);
        assert!(!loaded.config.completion.auto_trigger);
        assert_eq!(loaded.config.completion.max_buffer_words, 4096);
        assert!(!loaded.config.formatting.on_save);
        assert!(!loaded.config.key_hints.enabled);
        assert!(loaded.config.plugins.contains_key("theme_browser"));
    }

    #[test]
    fn bulk_configuration_falls_back_for_unknown_and_invalid_sibling_settings() {
        let loaded = Config::load_user_toml(
            r#"
scrolloff = 6

[completion]
auto_trigger = false
debounce_ms = "soon"
unknown_setting = true
"#,
            Path::new("/tmp/config.toml"),
            &[],
        )
        .unwrap();

        assert_eq!(loaded.recovery, ConfigRecovery::Partial);
        assert_eq!(loaded.config.scrolloff, Some(6));
        assert!(!loaded.config.completion.auto_trigger);
        assert!(loaded.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "CFG102" && diagnostic.path == "completion.debounce_ms"
        }));
        assert!(loaded.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "CFG101" && diagnostic.path == "completion.unknown_setting"
        }));
    }

    #[test]
    fn bulk_configuration_never_bypasses_capability_or_dynamic_entry_validation() {
        let base = embedded_config_value().unwrap();
        for source in [
            "[keys.normal]\nx = 'MoveDown'",
            "[plugins]\ncustom = 'custom.hk'",
            "[plugin_permissions.custom]\nprocess = ['git']",
            "[plugin_config.custom]\nenabled = true",
            "[agent]\ncommand = '/custom/codex'",
            "[languages.custom]\nextensions = ['custom']",
            "[matchit]\nenabled = true",
            "[lsp.servers.custom]\ncommand = 'custom-lsp'",
        ] {
            let value = toml::from_str(source).unwrap();
            assert!(
                try_merge_valid_user_config(&base, &value).is_none(),
                "{source}"
            );
        }
    }

    #[test]
    fn relative_line_numbers_are_an_optional_opt_in_setting() {
        let defaults = Config::load_user_toml("", Path::new("/tmp/config.toml"), &[]).unwrap();
        assert_eq!(defaults.config.relative_line_numbers, Some(false));

        let enabled = Config::load_user_toml(
            "relative_line_numbers = true",
            Path::new("/tmp/config.toml"),
            &[],
        )
        .unwrap();
        assert!(enabled.is_clean());
        assert_eq!(enabled.config.relative_line_numbers, Some(true));
    }

    #[test]
    fn wrap_window_navigation_is_enabled_by_default_and_configurable() {
        let defaults = Config::load_user_toml("", Path::new("/tmp/config.toml"), &[]).unwrap();
        assert_eq!(defaults.config.wrap_window_navigation, Some(true));

        let disabled = Config::load_user_toml(
            "wrap_window_navigation = false",
            Path::new("/tmp/config.toml"),
            &[],
        )
        .unwrap();
        assert!(disabled.is_clean());
        assert_eq!(disabled.config.wrap_window_navigation, Some(false));
    }

    #[test]
    fn invalid_wrap_window_navigation_falls_back_independently() {
        let loaded = Config::load_user_toml(
            r#"wrap_window_navigation = "yes""#,
            Path::new("/tmp/config.toml"),
            &[],
        )
        .unwrap();

        assert_eq!(loaded.config.wrap_window_navigation, Some(true));
        assert!(loaded.diagnostics.iter().any(|diagnostic| {
            diagnostic.path == "wrap_window_navigation"
                && diagnostic.fallback == "kept the previous valid value"
        }));
    }

    #[test]
    fn invalid_relative_line_numbers_falls_back_independently() {
        let loaded = Config::load_user_toml(
            r#"relative_line_numbers = "yes""#,
            Path::new("/tmp/config.toml"),
            &[],
        )
        .unwrap();

        assert_eq!(loaded.config.relative_line_numbers, Some(false));
        assert!(loaded.diagnostics.iter().any(|diagnostic| {
            diagnostic.path == "relative_line_numbers"
                && diagnostic.fallback == "kept the previous valid value"
        }));
    }

    #[test]
    fn malformed_user_config_uses_fail_closed_profile() {
        let loaded =
            Config::load_user_toml("[keys.normal", Path::new("/tmp/config.toml"), &[]).unwrap();

        assert_eq!(loaded.recovery, ConfigRecovery::WholeFileFallback);
        assert!(loaded.config.disable_ai);
        assert!(loaded.config.plugins.is_empty());
        assert!(loaded.config.plugin_permissions.is_empty());
        assert!(!loaded.config.lsp.enabled);
        assert!(!loaded.config.formatting.on_save);
        assert!(loaded.config.lsp.servers.is_empty());
        assert!(loaded.config.log_file.is_none());
        assert_eq!(loaded.config.theme, "red.json");
    }

    #[test]
    fn unreadable_user_config_uses_fail_closed_profile() {
        let directory = tempfile::tempdir().unwrap();
        let loaded = Config::load_user_file(directory.path(), &[]).unwrap();

        assert_eq!(loaded.recovery, ConfigRecovery::WholeFileFallback);
        assert_eq!(loaded.diagnostics[0].code, "CFG001");
        assert!(loaded.config.disable_ai);
        assert!(!loaded.config.lsp.enabled);
        assert!(!loaded.config.formatting.on_save);
    }

    #[test]
    fn invalid_action_sequence_is_rejected_as_one_unit() {
        let loaded = Config::load_user_toml(
            r#"
[keys.normal]
"q" = [ "MoveDown", "NotAnAction", "MoveUp" ]
"#,
            Path::new("/tmp/config.toml"),
            &[],
        )
        .unwrap();

        assert_eq!(
            loaded.config.keys.normal.get("q"),
            Config::load_user_toml("", Path::new("/tmp/config.toml"), &[])
                .unwrap()
                .config
                .keys
                .normal
                .get("q")
        );
        assert_eq!(
            loaded
                .diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.path == r#"keys.normal["q"]"#)
                .count(),
            1
        );
    }

    #[test]
    fn invalid_capability_entries_fail_closed() {
        let loaded = Config::load_user_toml(
            r#"
[plugin_permissions.git]
process = "git"

[lsp.servers.rust]
command = ["rust-analyzer"]
"#,
            Path::new("/tmp/config.toml"),
            &[],
        )
        .unwrap();

        assert!(!loaded.config.plugin_permissions.contains_key("git"));
        assert!(!loaded.config.lsp.servers.contains_key("rust"));
    }

    #[test]
    fn diagnostics_never_include_rejected_values() {
        let secret = "credential-value-that-must-not-appear";
        let loaded = Config::load_user_toml(
            &format!(
                r#"
[agent]
args = "{secret}"
"#
            ),
            Path::new("/tmp/config.toml"),
            &[],
        )
        .unwrap();

        assert!(loaded
            .diagnostics
            .iter()
            .all(|diagnostic| !diagnostic.format().contains(secret)));

        let malformed = Config::load_user_toml(
            &format!("agent = \"{secret}"),
            Path::new("/tmp/config.toml"),
            &[],
        )
        .unwrap();
        assert!(!malformed.diagnostics[0].format().contains(secret));
    }

    #[test]
    fn loading_never_rewrites_user_config() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        let contents = "[commands]\nwrite = \"Save\"\n";
        fs::write(&path, contents).unwrap();

        Config::load_user_file(&path, &[]).unwrap();

        assert_eq!(fs::read_to_string(path).unwrap(), contents);
    }

    #[test]
    fn strict_override_does_not_restore_quarantined_default_servers() {
        let loaded = Config::load_user_toml(
            r#"
[lsp.servers.rust]
command = ["rust-analyzer"]
"#,
            Path::new("/tmp/config.toml"),
            &[r#"theme = "mocha.json""#.to_string()],
        )
        .unwrap();

        assert!(!loaded.config.lsp.servers.contains_key("rust"));
    }

    #[test]
    fn strict_override_identifies_its_index() {
        let error = Config::load_user_toml(
            "",
            Path::new("/tmp/config.toml"),
            &[
                r#"theme = "mocha.json""#.to_string(),
                "commands.foo = 1".to_string(),
            ],
        )
        .unwrap_err();

        assert!(error.to_string().contains("override #2"));
    }

    #[test]
    fn diagnostic_paths_quote_dynamic_keys() {
        assert_eq!(
            render_path(&["keys".to_string(), "normal".to_string(), "/".to_string()]),
            r#"keys.normal["/"]"#
        );
        assert_eq!(
            render_path(&[
                "lsp".to_string(),
                "servers".to_string(),
                "foo.bar".to_string()
            ]),
            r#"lsp.servers["foo.bar"]"#
        );
    }

    #[test]
    fn diagnostic_spans_use_the_full_table_path() {
        let contents = r#"
[keys.normal." "]
"c" = "NotAnAction"

[keys.normal."d"]
"c" = "DumpCapabilities"
"#;
        let loaded = Config::load_user_toml(contents, Path::new("/tmp/config.toml"), &[]).unwrap();
        let diagnostic = loaded
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.path == r#"keys.normal[" "]["c"]"#)
            .unwrap();

        assert_eq!(diagnostic.line, Some(3));
        assert_eq!(&contents[diagnostic.span.clone().unwrap()], r#""c""#);
    }

    #[test]
    fn test_persist_config() {
        let config = Config {
            theme: "theme/nightfox.json".to_string(),
            keys: Keys {
                normal: HashMap::from([
                    (
                        "o".to_string(),
                        KeyAction::Single(Action::InsertLineBelowCursor),
                    ),
                    (
                        "i".to_string(),
                        KeyAction::Single(Action::EnterMode(Mode::Normal)),
                    ),
                ]),
                insert: HashMap::new(),
                command: HashMap::new(),
                visual: HashMap::new(),
                visual_line: HashMap::new(),
                visual_block: HashMap::new(),
            },
            ..Default::default()
        };

        let toml = toml::to_string(&config).unwrap();
        println!("{toml}");
    }

    #[test]
    fn update_theme_config_replaces_existing_theme_line() {
        let contents = r#"# sample
# theme = "old-commented.json"
theme = "mocha.json"

[keys.normal]
"t" = { PluginCommand = "ThemeBrowser" }
"#;

        let updated =
            update_appearance_config(contents, Some("kanso-zen.json"), None, None, None).unwrap();

        assert_eq!(
            updated,
            r#"# sample
# theme = "old-commented.json"
theme = "kanso-zen.json"

[keys.normal]
"t" = { PluginCommand = "ThemeBrowser" }
"#
        );
    }

    #[test]
    fn update_theme_config_appends_theme_when_missing() {
        let updated = update_appearance_config(
            "[keys.normal]\n",
            Some("kanso-pearl.json"),
            None,
            None,
            None,
        )
        .unwrap();

        assert_eq!(updated, "theme = \"kanso-pearl.json\"\n[keys.normal]\n");
    }

    #[test]
    fn update_statusline_config_preserves_unrelated_settings_and_comments() {
        let contents = r#"# keep this comment
theme = "mocha.json"

[statusline]
left = ["filename"]
right = ["position"]

[statusline.icons]
style = "ascii"
color = false

[keys.normal]
"x" = "DeleteChar"
"#;
        let statusline = StatuslineConfig {
            left: vec![StatuslineSection::Mode, StatuslineSection::Filename],
            right: vec![StatuslineSection::Syntax, StatuslineSection::Position],
            icons: PickerIconsConfig {
                style: PickerIconStyle::Unicode,
                color: true,
            },
        };

        let updated = update_statusline_config_contents(contents, &statusline).unwrap();
        let value = updated.parse::<toml::Value>().unwrap();

        assert!(updated.contains("# keep this comment"));
        assert!(updated.contains("[keys.normal]"));
        assert!(updated.contains(r#""x" = "DeleteChar""#));
        assert_eq!(
            value["statusline"]["left"].as_array().unwrap(),
            &vec!["mode".into(), "filename".into()]
        );
        assert_eq!(
            value["statusline"]["icons"]["style"].as_str(),
            Some("unicode")
        );
        assert_eq!(value["statusline"]["icons"]["color"].as_bool(), Some(true));
        assert_eq!(updated.matches("[statusline]").count(), 1);
        assert!(updated.contains("[statusline.icons]"));
    }

    #[test]
    fn update_statusline_config_keeps_comments_in_every_spelling() {
        let new = StatuslineConfig {
            left: vec![StatuslineSection::Mode],
            right: vec![StatuslineSection::Position],
            icons: PickerIconsConfig {
                style: PickerIconStyle::Unicode,
                color: true,
            },
        };
        for contents in [
            r#"# top of the file

# about the status line
[statusline] # header
# about left
left = ["filename"] # short
right = ["position"]

# about icons
[statusline.icons]
# about style
style = "ascii" # plain
color = false # no color

# about keys
[keys.normal]
"x" = "DeleteChar"
"#,
            "[statusline]\n# about left\nleft = [] # short\nicons = { style = \"ascii\" } # icons\n",
            "# only icons\n[statusline.icons]\nstyle = \"ascii\" # plain\n",
            "# inline\nstatusline = { left = [] } # after\ntheme = \"mocha.json\"\n",
            "statusline = 3\n",
            "# dotted\nstatusline.left = [] # after\ntheme = \"mocha.json\"\n",
        ] {
            let updated = update_statusline_config_contents(contents, &new).unwrap();
            let config: Config = Config::load_user_toml(&updated, Path::new("config.toml"), &[])
                .unwrap()
                .config;
            assert_eq!(config.statusline, new, "{updated}");
            for comment in contents.lines().filter_map(|line| line.split_once('#')) {
                assert!(updated.contains(comment.1), "{comment:?} in:\n{updated}");
            }
        }
    }

    #[test]
    fn config_updates_preserve_crlf_and_detect_competing_writers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let initial = "theme = 'red.json'\r\n# keep\r\n";
        let first_write = write_config_atomically(&path, |_| {
            fs::write(&path, initial)?;
            Ok("stale".into())
        });
        assert!(first_write.is_err());
        write_config_atomically(&path, |contents| {
            assert_eq!(contents, initial);
            assert!(Config::persist_copilot_enabled(&path, true).is_err());
            update_appearance_config(contents, Some("latte.json"), None, None, None)
        })
        .unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "theme = \"latte.json\"\r\n# keep\r\n"
        );
        Config::persist_copilot_enabled(&path, true).unwrap();

        let competing_write = write_config_atomically(&path, |_| {
            fs::write(&path, initial)?;
            Ok("stale".into())
        });
        assert!(competing_write.is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), initial);
    }

    #[test]
    fn update_statusline_config_refuses_to_overwrite_malformed_toml() {
        let error =
            update_statusline_config_contents("[statusline\n", &StatuslineConfig::default())
                .unwrap_err();

        assert!(error.to_string().contains("could not update config.toml"));
    }

    #[test]
    fn update_copilot_config_preserves_other_settings_and_comments() {
        let contents = "# user settings\ntheme = 'mocha.json'\n\n[copilot] # provider\n# consent\nenabled = false # remembered\ncommand = 'custom-copilot'\nargs = ['--stdio']\n\n[keys.normal]\n'x' = 'DeleteChar'\n";
        let updated = update_copilot_config_contents(contents, true).unwrap();
        assert_eq!(
            updated,
            contents.replacen("enabled = false", "enabled = true", 1)
        );
        assert_eq!(
            update_copilot_config_contents(&updated, false).unwrap(),
            contents
        );
    }

    #[test]
    fn update_copilot_config_supports_missing_inline_and_dotted_tables() {
        for contents in [
            "",
            "theme = 'mocha.json'\n",
            "[copilot]\ncommand = 'custom-copilot'\n",
            "copilot = { enabled = false, command = 'custom-copilot' }\n",
            "copilot.enabled = false\ncopilot.command = 'custom-copilot'\n",
        ] {
            let updated = update_copilot_config_contents(contents, true).unwrap();
            let config = Config::from_user_toml_with_overrides(&updated, &[]).unwrap();
            assert!(config.copilot.enabled, "{updated}");
            if contents.contains("custom-copilot") {
                assert_eq!(config.copilot.command, "custom-copilot");
            }
            assert_eq!(
                update_copilot_config_contents(&updated, true).unwrap(),
                updated
            );
        }
    }

    #[test]
    fn persist_copilot_config_creates_and_reloads_user_setting() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("red/config.toml");
        for enabled in [true, false] {
            Config::persist_copilot_enabled(&path, enabled).unwrap();
            assert_eq!(
                Config::load_user_file(&path, &[])
                    .unwrap()
                    .config
                    .copilot
                    .enabled,
                enabled
            );
        }
    }

    #[test]
    fn persist_copilot_config_leaves_invalid_files_untouched() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        for contents in [
            "[copilot\n",
            "copilot = 42\n",
            "[copilot.enabled]\nvalue = true\n",
        ] {
            fs::write(&path, contents).unwrap();
            assert!(Config::persist_copilot_enabled(&path, true).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), contents);
        }
    }

    #[cfg(unix)]
    #[test]
    fn persist_copilot_config_preserves_symlinks_and_permissions() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("dotfiles.toml");
        let path = directory.path().join("config.toml");
        fs::write(&target, "[copilot]\nenabled = false\n").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
        symlink(&target, &path).unwrap();
        Config::persist_copilot_enabled(&path, true).unwrap();
        assert!(fs::symlink_metadata(&path)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(
            Config::load_user_file(&target, &[])
                .unwrap()
                .config
                .copilot
                .enabled
        );
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }

    #[test]
    fn check_server_commands_only_reports_configured_executables() {
        let mut loaded = Config::load_user_toml(
            "[lsp.servers.rust]\ncommand = '/missing/red-test-executable'",
            Path::new("config.toml"),
            &[],
        )
        .unwrap();
        loaded.check_server_commands();
        assert_eq!(loaded.diagnostics.len(), 1);
        assert_eq!(
            loaded.diagnostics[0].path,
            r#"lsp.servers["rust"]["command"]"#
        );
        assert!(loaded.diagnostics[0]
            .message
            .contains("/missing/red-test-executable"));
    }

    #[test]
    fn test_lsp_config_defaults_to_rust() {
        let config: Config = toml::from_str(
            r#"
theme = "theme/nightfox.json"

[keys]
"#,
        )
        .unwrap();

        let rust = config.lsp.servers.get("rust").unwrap();
        let typescript = config.lsp.servers.get("typescript").unwrap();
        assert!(config.lsp.enabled);
        assert_eq!(rust.command, "rust-analyzer");
        assert_eq!(rust.args, vec!["-v"]);
        assert_eq!(rust.language_id, "rust");
        assert_eq!(rust.file_extensions, vec!["rs"]);
        assert_eq!(typescript.command, "typescript-language-server");
        let fish = config.lsp.servers.get("fish").unwrap();
        assert_eq!(fish.command, "fish-lsp");
        assert_eq!(fish.args, vec!["start"]);
        assert_eq!(fish.documents(), vec![document("fish", &["fish"])]);
        assert_eq!(fish.root_markers, vec!["config.fish", ".git"]);
        let husk = config.lsp.servers.get("husk").unwrap();
        assert_eq!(
            husk.command,
            std::env::current_exe()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        );
        assert_eq!(husk.args, vec!["husk", "lsp", "--stdio"]);
        assert_eq!(husk.documents(), vec![document("husk", &["hk", "husk"])]);
        assert_eq!(husk.root_markers, vec!["Husk.toml", ".git"]);
        assert_eq!(
            husk.initialization_options
                .as_ref()
                .and_then(|options| options.get("looseSemanticProfile")),
            Some(&json!("legacyJavaScript"))
        );
        assert!(husk
            .initialization_options
            .as_ref()
            .and_then(|options| options.get("declarations"))
            .and_then(Value::as_array)
            .is_some_and(
                |declarations| declarations.iter().any(|declaration| declaration
                    .as_str()
                    .is_some_and(|source| source.contains("mod global red")))
            ));
        assert!(config.lsp.servers.contains_key("markdown"));
        let python = &config.lsp.servers["python"];
        assert_eq!(python.command, "pyright-langserver");
        assert_eq!(python.args, ["--stdio"]);
        assert_eq!(
            python.documents(),
            [document("python", &["py", "pyw", "pyi"])]
        );
        assert!(config.lsp.servers.contains_key("json"));
        assert!(config.lsp.servers.contains_key("toml"));
        assert!(config.lsp.servers.contains_key("yaml"));
        let lua = config.lsp.servers.get("lua").unwrap();
        assert_eq!(lua.command, "lua-language-server");
        assert_eq!(lua.documents(), vec![document("lua", &["lua"])]);
    }

    #[test]
    fn config_overrides_replace_scalars_and_merge_nested_tables() {
        let config = Config::from_toml_with_overrides(
            r#"
theme = "mocha.json"
mouse_scroll_lines = 3

[keys.normal]
"Ctrl-p" = "FilePicker"

[plugins]
buffer_picker = "buffer_picker.lua"
"#,
            &[
                r#"theme = "nightfox.json""#.to_string(),
                r#"keys.normal."Ctrl-t" = { PluginCommand = "LspDocumentSymbols" }"#.to_string(),
                r#"plugins.lsp_symbols = "/tmp/lsp_symbols.lua""#.to_string(),
            ],
        )
        .unwrap();

        assert_eq!(config.theme, "nightfox.json");
        assert_eq!(config.mouse_scroll_lines, Some(3));
        assert_eq!(
            config.keys.normal.get("Ctrl-p"),
            Some(&KeyAction::Single(Action::FilePicker))
        );
        assert_eq!(
            config.keys.normal.get("Ctrl-t"),
            Some(&KeyAction::Single(Action::PluginCommand(
                "LspDocumentSymbols".to_string()
            )))
        );
        assert_eq!(
            config.plugins.get("buffer_picker").map(String::as_str),
            Some("buffer_picker.lua")
        );
        assert_eq!(
            config.plugins.get("lsp_symbols").map(String::as_str),
            Some("/tmp/lsp_symbols.lua")
        );
    }

    #[cfg(feature = "helix")]
    #[test]
    fn helix_viewport_defaults_follow_the_model_and_respect_explicit_settings() {
        for (user, overrides, expected) in [
            ("", vec![], (Some(true), Some(3))),
            (
                "",
                vec!["editing_model=helix".into()],
                (Some(false), Some(5)),
            ),
            (
                "editing_model = 'helix'\nwrap = true\nscrolloff = 3",
                vec![],
                (Some(true), Some(3)),
            ),
            (
                "editing_model = 'helix'",
                vec!["scrolloff=0".into()],
                (Some(false), Some(0)),
            ),
            (
                "editing_model = 'helix'",
                vec!["editing_model=vim".into()],
                (Some(true), Some(3)),
            ),
        ] {
            let config = Config::from_user_toml_with_overrides(user, &overrides).unwrap();
            assert_eq!((config.wrap, config.scrolloff), expected);
        }
    }

    #[test]
    fn later_config_overrides_win() {
        let config = Config::from_toml_with_overrides(
            r#"
theme = "mocha.json"

[keys]
"#,
            &[
                r#"theme = "nightfox.json""#.to_string(),
                r#"theme = "latte.json""#.to_string(),
            ],
        )
        .unwrap();

        assert_eq!(config.theme, "latte.json");
    }

    #[test]
    fn config_override_errors_include_override_index() {
        let err = Config::from_toml_with_overrides(
            r#"
theme = "mocha.json"

[keys]
"#,
            &[
                r#"theme = "nightfox.json""#.to_string(),
                "theme =".to_string(),
            ],
        )
        .unwrap_err();

        assert!(err.to_string().contains("config override #2"));
    }

    #[test]
    fn user_config_is_layered_over_bundled_defaults() {
        let config = Config::from_user_toml_with_overrides(
            r#"
theme = "latte.json"
disabled_plugins = ["fidget"]

[keys.normal]
"Ctrl-x" = "FilePicker"
"#,
            &[],
        )
        .unwrap();

        assert_eq!(config.theme, "latte.json");
        assert_eq!(
            config.keys.normal.get("Ctrl-t"),
            Some(&KeyAction::Single(Action::PluginCommand(
                "LspDocumentSymbols".to_string()
            )))
        );
        assert_eq!(
            config.keys.normal.get("Ctrl-x"),
            Some(&KeyAction::Single(Action::FilePicker))
        );
        assert!(!config.plugins.contains_key("fidget"));
        assert!(config.disabled_plugin_paths.contains_key("fidget"));
        assert!(config.plugins.contains_key("theme_browser"));
    }

    #[test]
    fn disable_ai_removes_the_bundled_agent_surface() {
        let config = Config::from_user_toml_with_overrides("disable_ai = true", &[]).unwrap();

        assert!(config.disable_ai);
        assert!(!config.plugins.contains_key("agent"));
    }

    #[test]
    fn custom_codex_command_is_parsed_without_shell_expansion() {
        let config = Config::from_user_toml_with_overrides(
            r#"
[agent]
command = "/opt/codex"
args = ["--strict-config"]
env = { NO_BROWSER = "1" }
"#,
            &[],
        )
        .unwrap();

        assert_eq!(config.agent.command.as_deref(), Some("/opt/codex"));
        assert_eq!(config.agent.args, ["--strict-config"]);
        assert_eq!(
            config.agent.env.get("NO_BROWSER").map(String::as_str),
            Some("1")
        );
        assert!(config.agent.native_codex);
        assert!(!config.agent.follow_tool_calls);
        assert!(config.agent.auto_apply_inline_edits);
        assert!(!config.agent.allow_sensitive_paths);
        assert!(config.agent.enabled_mcp_servers.is_empty());
        assert!(config.agent.enabled_codex_features.is_empty());
    }

    #[test]
    fn native_codex_is_the_default_and_editor_only_is_sticky() {
        assert!(AgentConfig::default().native_codex);
        let load = |user: &str, overrides: &[String]| {
            Config::from_user_toml_with_overrides(user, overrides)
                .unwrap()
                .agent
                .native_codex
        };
        assert!(load("", &[]));
        assert!(load("[agent]\nfollow_tool_calls = true", &[]));
        let restricted = "[agent]\nnative_codex = false";
        assert!(!load(restricted, &[]));
        assert!(!load("", &["agent.native_codex=false".into()]));
        assert!(load(restricted, &["agent.native_codex=true".into()]));
    }

    #[test]
    fn agent_runtime_policy_and_behavior_are_configurable() {
        let config = Config::from_user_toml_with_overrides(
            r#"
[agent]
backend = "claude"
claude_command = "/opt/claude"
flare_model = "luna"
follow_tool_calls = true
auto_apply_inline_edits = false
allow_sensitive_paths = true
enabled_mcp_servers = ["github", "linear"]
enabled_codex_features = ["apps", "plugins", "orchestrator_mcp"]
"#,
            &[],
        )
        .unwrap();

        let backend = crate::agent_backend::ids::BackendKind::Claude;
        assert_eq!(config.agent.backend, backend);
        assert_eq!(config.agent.claude_command.as_deref(), Some("/opt/claude"));
        assert_eq!(config.agent.flare_model.as_deref(), Some("luna"));
        assert!(config.agent.follow_tool_calls);
        assert!(!config.agent.auto_apply_inline_edits);
        assert!(config.agent.allow_sensitive_paths);
        assert_eq!(config.agent.enabled_mcp_servers, ["github", "linear"]);
        assert_eq!(
            config.agent.enabled_codex_features,
            [
                AgentCodexFeature::Apps,
                AgentCodexFeature::Plugins,
                AgentCodexFeature::OrchestratorMcp,
            ]
        );
    }

    #[test]
    fn default_config_maps_star_to_search_word_under_cursor() {
        let config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();

        assert_eq!(
            config.keys.normal.get("*"),
            Some(&KeyAction::Single(Action::SearchWordUnderCursor))
        );
    }

    #[test]
    fn default_config_maps_ctrl_n_to_next_occurrence() {
        let config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();

        assert_eq!(
            config.keys.normal.get("Ctrl-n"),
            Some(&KeyAction::Single(Action::SelectNextOccurrence))
        );
    }

    #[test]
    fn default_config_maps_ctrl_arrows_to_vertical_cursors() {
        let config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();

        assert_eq!(
            config.keys.normal.get("Ctrl-Up"),
            Some(&KeyAction::Single(Action::AddCursorUp))
        );
        assert_eq!(
            config.keys.normal.get("Ctrl-Down"),
            Some(&KeyAction::Single(Action::AddCursorDown))
        );
    }

    #[test]
    fn default_config_maps_shift_d_to_line_diagnostics() {
        let config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();

        assert_eq!(
            config.keys.normal.get("D"),
            Some(&KeyAction::Single(Action::ShowLineDiagnostics))
        );
    }

    #[test]
    fn default_config_maps_diagnostic_navigation() {
        let config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();

        let Some(KeyAction::Nested(previous)) = config.keys.normal.get("[") else {
            panic!("expected [ prefix");
        };
        assert_eq!(
            previous.get("d"),
            Some(&KeyAction::Single(Action::PreviousDiagnostic))
        );

        let Some(KeyAction::Nested(next)) = config.keys.normal.get("]") else {
            panic!("expected ] prefix");
        };
        assert_eq!(
            next.get("d"),
            Some(&KeyAction::Single(Action::NextDiagnostic))
        );
    }

    #[test]
    fn default_config_maps_neovim_style_search_keys() {
        let config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();

        assert_eq!(config.search, SearchConfig::default());
        assert_eq!(
            config.keys.normal.get("/"),
            Some(&KeyAction::Single(Action::EnterSearch(
                SearchDirection::Forward
            )))
        );
        assert_eq!(
            config.keys.normal.get("?"),
            Some(&KeyAction::Single(Action::EnterSearch(
                SearchDirection::Backward
            )))
        );
        assert_eq!(
            config.keys.normal.get("n"),
            Some(&KeyAction::Single(Action::RepeatSearch))
        );
        assert_eq!(
            config.keys.normal.get("N"),
            Some(&KeyAction::Single(Action::RepeatSearchOpposite))
        );
    }

    #[test]
    fn picker_config_defaults_to_bottom_input() {
        let config: Config = toml::from_str(
            r#"
theme = "mocha.json"

[keys]
"#,
        )
        .unwrap();

        assert_eq!(config.picker.input_position, PickerInputPosition::Bottom);
        assert!(config.picker.tree_guides);
        assert_eq!(config.picker.icons.style, PickerIconStyle::NerdFont);
        assert!(config.picker.icons.color);
    }

    #[test]
    fn picker_tree_guides_can_be_disabled() {
        let loaded = Config::load_user_toml(
            "[picker]\ntree_guides = false\n",
            Path::new("/tmp/config.toml"),
            &[],
        )
        .unwrap();

        assert!(!loaded.config.picker.tree_guides);
        assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    }

    #[test]
    fn picker_config_parses_top_input() {
        let config: Config = toml::from_str(
            r#"
theme = "mocha.json"

[picker]
input_position = "top"

[keys]
"#,
        )
        .unwrap();

        assert_eq!(config.picker.input_position, PickerInputPosition::Top);
    }

    #[test]
    fn diagnostic_gutter_signs_default_to_nerd_font_icons() {
        let config: Config = toml::from_str(
            r#"
theme = "mocha.json"

[keys]
"#,
        )
        .unwrap();

        assert!(config.diagnostics.gutter_signs);
        assert_eq!(config.diagnostics.icon_style, PickerIconStyle::NerdFont);
    }

    #[test]
    fn diagnostic_gutter_sign_configuration_parses_all_icon_styles() {
        for (value, expected) in [
            ("unicode", PickerIconStyle::Unicode),
            ("nerd_font", PickerIconStyle::NerdFont),
            ("ascii", PickerIconStyle::Ascii),
            ("none", PickerIconStyle::None),
        ] {
            let config = Config::from_user_toml_with_overrides(
                &format!(
                    r#"
[diagnostics]
gutter_signs = false
icon_style = "{value}"
"#
                ),
                &[],
            )
            .unwrap();

            assert!(!config.diagnostics.gutter_signs);
            assert_eq!(config.diagnostics.icon_style, expected);
        }
    }

    #[test]
    fn statusline_defaults_match_the_bundled_neovim_inspired_layout() {
        let config = Config::from_user_toml_with_overrides("", &[]).unwrap();

        assert_eq!(
            config.statusline.left,
            [
                StatuslineSection::Mode,
                StatuslineSection::Diagnostics,
                StatuslineSection::GitBranch,
                StatuslineSection::Filename,
            ]
        );
        assert_eq!(
            config.statusline.right,
            [
                StatuslineSection::Position,
                StatuslineSection::Syntax,
                StatuslineSection::AgentActivity,
            ]
        );
        assert_eq!(config.statusline.icons.style, PickerIconStyle::NerdFont);
        assert!(config.statusline.icons.color);
    }

    #[test]
    fn statusline_sections_can_move_between_sides_and_change_icon_style() {
        let config = Config::from_user_toml_with_overrides(
            r#"
[statusline]
left = ["syntax", "filename"]
right = ["mode", "git_branch", "position"]

[statusline.icons]
style = "ascii"
color = false
"#,
            &[],
        )
        .unwrap();

        assert_eq!(
            config.statusline.left,
            [StatuslineSection::Syntax, StatuslineSection::Filename]
        );
        assert_eq!(
            config.statusline.right,
            [
                StatuslineSection::Mode,
                StatuslineSection::GitBranch,
                StatuslineSection::Position,
            ]
        );
        assert_eq!(config.statusline.icons.style, PickerIconStyle::Ascii);
        assert!(!config.statusline.icons.color);
    }

    #[test]
    fn every_statusline_section_round_trips_through_toml() {
        let statusline = StatuslineConfig {
            left: StatuslineSection::ALL.to_vec(),
            right: Vec::new(),
            icons: PickerIconsConfig::default(),
        };

        let serialized = toml::to_string(&statusline).unwrap();
        let parsed = toml::from_str::<StatuslineConfig>(&serialized).unwrap();

        assert_eq!(parsed.left, StatuslineSection::ALL);
        assert!(parsed.right.is_empty());
    }

    #[test]
    fn invalid_statusline_section_keeps_the_default_side() {
        let loaded = Config::load_user_toml(
            r#"
[statusline]
left = ["mode", "weather"]
"#,
            Path::new("/tmp/config.toml"),
            &[],
        )
        .unwrap();

        assert_eq!(
            loaded.config.statusline.left,
            StatuslineConfig::default().left
        );
        assert!(loaded
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.path == "statusline.left"));
    }

    #[test]
    fn picker_icon_config_parses_all_styles_and_defaults_to_color() {
        for (value, expected) in [
            ("unicode", PickerIconStyle::Unicode),
            ("nerd_font", PickerIconStyle::NerdFont),
            ("ascii", PickerIconStyle::Ascii),
            ("none", PickerIconStyle::None),
        ] {
            let config: Config = toml::from_str(&format!(
                r#"
theme = "mocha.json"

[picker.icons]
style = "{value}"

[keys]
"#
            ))
            .unwrap();

            assert_eq!(config.picker.icons.style, expected);
            assert!(config.picker.icons.color);
        }
    }

    #[test]
    fn picker_config_rejects_invalid_input_position() {
        let err = toml::from_str::<Config>(
            r#"
theme = "mocha.json"

[picker]
input_position = "left"

[keys]
"#,
        )
        .unwrap_err();

        assert!(err.to_string().contains("input_position"));
    }

    #[test]
    fn default_config_maps_vim_word_character_and_screen_motions() {
        let config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();

        assert_eq!(
            config.keys.normal.get("W"),
            Some(&KeyAction::Single(Action::MoveToNextBigWord))
        );
        assert_eq!(
            config.keys.normal.get(";"),
            Some(&KeyAction::Single(Action::RepeatCharSearch(1)))
        );
        assert_eq!(
            config.keys.normal.get("H"),
            Some(&KeyAction::Single(Action::MoveToViewportTop(1)))
        );
        assert_eq!(
            config.keys.normal.get("M"),
            Some(&KeyAction::Single(Action::MoveToViewportMiddle))
        );
        assert_eq!(
            config.keys.normal.get("L"),
            Some(&KeyAction::Single(Action::MoveToViewportBottom(1)))
        );
    }

    #[test]
    fn default_config_maps_vim_paragraph_and_sentence_motions() {
        let config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();

        for (key, action) in [
            ("{", Action::MoveToPreviousParagraph),
            ("}", Action::MoveToNextParagraph),
            ("(", Action::MoveToPreviousSentence),
            (")", Action::MoveToNextSentence),
        ] {
            assert_eq!(
                config.keys.normal.get(key),
                Some(&KeyAction::Single(action))
            );
        }
    }

    #[test]
    fn default_config_preserves_wrap_toggle_under_gw() {
        let config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();
        let Some(KeyAction::Nested(g)) = config.keys.normal.get("g") else {
            panic!("default config should map g to nested actions");
        };

        assert_eq!(g.get("W"), Some(&KeyAction::Single(Action::ToggleWrap)));
    }

    #[test]
    fn default_config_maps_last_visual_restore_and_visual_indent() {
        let config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();
        let Some(KeyAction::Nested(normal_g)) = config.keys.normal.get("g") else {
            panic!("default config should map normal g to nested actions");
        };
        let Some(KeyAction::Nested(visual_g)) = config.keys.visual.get("g") else {
            panic!("default config should map visual g to nested actions");
        };

        let restore = Some(&KeyAction::Single(Action::RestoreLastVisualSelection));
        assert_eq!(normal_g.get("v"), restore);
        assert_eq!(visual_g.get("v"), restore);
        assert_eq!(
            config.keys.visual.get(":"),
            Some(&KeyAction::Single(Action::EnterMode(Mode::Command)))
        );
        assert_eq!(
            config.keys.visual.get(">"),
            Some(&KeyAction::Single(Action::IndentSelection(1)))
        );
        assert_eq!(
            config.keys.visual.get("<"),
            Some(&KeyAction::Single(Action::UnindentSelection(1)))
        );
    }

    #[test]
    fn default_config_maps_matchit_keys() {
        let config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();

        assert_eq!(
            config.keys.normal.get("%"),
            Some(&KeyAction::Single(Action::MatchitForward))
        );
        let Some(KeyAction::Nested(g)) = config.keys.normal.get("g") else {
            panic!("default config should map g to nested actions");
        };
        assert_eq!(
            g.get("%"),
            Some(&KeyAction::Single(Action::MatchitBackward))
        );
    }

    #[test]
    fn default_config_maps_normal_and_visual_comment_and_format_operators() {
        let config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();

        let Some(KeyAction::Nested(normal_g)) = config.keys.normal.get("g") else {
            panic!("default config should map normal g to nested actions");
        };
        assert_eq!(
            normal_g.get("c"),
            Some(&KeyAction::Single(Action::StartCommentOperator(1)))
        );
        assert_eq!(
            normal_g.get("q"),
            Some(&KeyAction::Single(Action::StartFormatOperator(1)))
        );

        let Some(KeyAction::Nested(visual_g)) = config.keys.visual.get("g") else {
            panic!("default config should map visual g to nested actions");
        };
        assert_eq!(
            visual_g.get("c"),
            Some(&KeyAction::Multiple(vec![
                Action::ToggleCommentSelection,
                Action::EnterMode(Mode::Normal),
            ]))
        );
        assert_eq!(
            visual_g.get("q"),
            Some(&KeyAction::Multiple(vec![
                Action::FormatSelection,
                Action::EnterMode(Mode::Normal),
            ]))
        );
    }

    #[test]
    fn comment_configuration_defaults_cover_line_and_wrapping_comments() {
        let config = Config::default();

        assert_eq!(config.commenting.text_width, 100);
        assert!(config.commenting.auto_wrap);
        assert!(config.commenting.continue_on_enter);
        assert!(config.commenting.continue_on_open_line);
        assert_eq!(config.commenting.languages["fish"], "# %s");
        assert_eq!(config.commenting.languages["rust"], "// %s");
        assert_eq!(config.commenting.languages["python"], "# %s");
        assert_eq!(config.commenting.languages["lua"], "-- %s");
        assert_eq!(config.commenting.languages["html"], "<!-- %s -->");
        assert_eq!(config.commenting.languages["css"], "/* %s */");
        assert!(!config.commenting.languages.contains_key("json"));
    }

    #[test]
    fn comment_formatting_supports_global_and_language_overrides() {
        let loaded = Config::load_user_toml(
            "[commenting]\ntext_width = 88\nauto_wrap = false\ncontinue_on_enter = false\ncontinue_on_open_line = false\n[languages.rust]\ntext_width = 92\n",
            Path::new("/tmp/config.toml"),
            &[],
        )
        .unwrap();

        assert_eq!(loaded.config.commenting.text_width, 88);
        assert!(!loaded.config.commenting.auto_wrap);
        assert!(!loaded.config.commenting.continue_on_enter);
        assert!(!loaded.config.commenting.continue_on_open_line);
        assert_eq!(loaded.config.languages["rust"].text_width, Some(92));
    }

    #[test]
    fn invalid_comment_formatting_field_recovers_independently() {
        let loaded = Config::load_user_toml(
            "[commenting]\nauto_wrap = \"yes\"\ncontinue_on_enter = false\n",
            Path::new("/tmp/config.toml"),
            &[],
        )
        .unwrap();

        assert!(loaded.config.commenting.auto_wrap);
        assert!(!loaded.config.commenting.continue_on_enter);
        assert!(loaded.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "CFG102" && diagnostic.path == "commenting.auto_wrap"
        }));
    }

    #[test]
    fn user_comment_templates_merge_without_discarding_language_defaults() {
        let loaded = Config::load_user_toml(
            "[commenting.languages]\nrust = \"/* %s */\"\ncustom = \"; %s\"\n",
            Path::new("/tmp/config.toml"),
            &[],
        )
        .unwrap();

        assert_eq!(loaded.config.commenting.languages["rust"], "/* %s */");
        assert_eq!(loaded.config.commenting.languages["custom"], "; %s");
        assert_eq!(loaded.config.commenting.languages["python"], "# %s");
    }

    #[test]
    fn invalid_comment_template_type_recovers_independently() {
        let loaded = Config::load_user_toml(
            "[commenting.languages]\nrust = 42\npython = \"## %s\"\n",
            Path::new("/tmp/config.toml"),
            &[],
        )
        .unwrap();

        assert_eq!(loaded.config.commenting.languages["rust"], "// %s");
        assert_eq!(loaded.config.commenting.languages["python"], "## %s");
        assert!(loaded.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "CFG102" && diagnostic.path == r#"commenting.languages["rust"]"#
        }));
    }

    #[test]
    fn strict_overrides_accept_comment_template_paths() {
        let loaded = Config::load_user_toml(
            "",
            Path::new("/tmp/config.toml"),
            &["commenting.languages.rust = \"/* %s */\"".to_string()],
        )
        .unwrap();

        assert_eq!(loaded.config.commenting.languages["rust"], "/* %s */");
    }

    #[test]
    fn matchit_config_defaults_and_language_groups() {
        let config = Config::from_toml_with_overrides(
            r#"
theme = "mocha.json"

[keys]

[matchit.languages.vim]
groups = [["\\bif\\b", "\\belse\\b", "\\bendif\\b"]]
"#,
            &[],
        )
        .unwrap();

        assert!(config.matchit.enabled);
        assert_eq!(
            config.matchit.pairs,
            vec![
                ["(".to_string(), ")".to_string()],
                ["{".to_string(), "}".to_string()],
                ["[".to_string(), "]".to_string()],
            ]
        );
        assert_eq!(
            config.matchit.languages["vim"].groups,
            vec![vec![
                "\\bif\\b".to_string(),
                "\\belse\\b".to_string(),
                "\\bendif\\b".to_string()
            ]]
        );
    }

    #[test]
    fn default_config_enables_window_management_prefix() {
        let config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();
        let Some(KeyAction::Nested(ctrl_w)) = config.keys.normal.get("Ctrl-w") else {
            panic!("default config should map Ctrl-w to window management actions");
        };

        for (key, action) in [
            ("h", Action::MoveWindowLeft),
            ("j", Action::MoveWindowDown),
            ("k", Action::MoveWindowUp),
            ("l", Action::MoveWindowRight),
            ("H", Action::MoveWindowToLeft),
            ("J", Action::MoveWindowToBottom),
            ("K", Action::MoveWindowToTop),
            ("L", Action::MoveWindowToRight),
        ] {
            assert_eq!(ctrl_w.get(key), Some(&KeyAction::Single(action)));
        }

        assert_eq!(
            ctrl_w.get("s"),
            Some(&KeyAction::Single(Action::SplitHorizontal))
        );
        for key in ["v", "d"] {
            assert_eq!(
                ctrl_w.get(key),
                Some(&KeyAction::Single(Action::SplitVertical))
            );
        }
        assert_eq!(
            ctrl_w.get("r"),
            Some(&KeyAction::Single(Action::EnterPaneResizeMode))
        );
        for (key, action) in [
            ("+", Action::ResizeWindowDown(1)),
            ("-", Action::ResizeWindowUp(1)),
            ("<", Action::ResizeWindowLeft(1)),
            (">", Action::ResizeWindowRight(1)),
        ] {
            assert_eq!(ctrl_w.get(key), Some(&KeyAction::Single(action)));
        }
        assert_eq!(
            ctrl_w.get("w"),
            Some(&KeyAction::Single(Action::NextWindow))
        );
        assert_eq!(
            ctrl_w.get("W"),
            Some(&KeyAction::Single(Action::PreviousWindow))
        );
        assert_eq!(
            ctrl_w.get("c"),
            Some(&KeyAction::Single(Action::CloseWindow))
        );
        assert_eq!(
            ctrl_w.get("="),
            Some(&KeyAction::Single(Action::BalanceWindows))
        );
        assert_eq!(
            ctrl_w.get("_"),
            Some(&KeyAction::Single(Action::MaximizeWindow))
        );
        assert_eq!(
            ctrl_w.get("z"),
            Some(&KeyAction::Single(Action::TogglePaneZoom))
        );
        assert_eq!(
            ctrl_w.get("o"),
            Some(&KeyAction::Single(Action::OnlyWindow))
        );
    }

    #[test]
    fn default_config_maps_lsp_navigation_and_actions() {
        let config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();

        assert_eq!(
            config.keys.normal.get("Ctrl-t"),
            Some(&KeyAction::Single(Action::PluginCommand(
                "LspDocumentSymbols".to_string()
            )))
        );
        assert_eq!(
            config.plugins.get("lsp_symbols").map(String::as_str),
            Some("lsp_symbols.lua")
        );
        assert_eq!(
            config.plugins.get("cool_search").map(String::as_str),
            Some("cool_search.lua")
        );
        assert_eq!(
            config.plugins.get("inlay_hints").map(String::as_str),
            Some("inlay_hints.lua")
        );

        let Some(KeyAction::Nested(leader)) = config.keys.normal.get(" ") else {
            panic!("expected a Space leader mapping");
        };
        assert_eq!(
            leader.get("w"),
            Some(&KeyAction::Single(Action::PluginCommand(
                "LspWorkspaceSymbols".to_string()
            )))
        );
        assert_eq!(
            leader.get("k"),
            Some(&KeyAction::Single(Action::PluginCommand(
                "LspReferences".to_string()
            )))
        );
        assert_eq!(
            leader.get("d"),
            Some(&KeyAction::Single(Action::OpenDiagnosticsPicker))
        );
        assert_eq!(
            leader.get("D"),
            Some(&KeyAction::Single(Action::OpenErrorDiagnosticsPicker))
        );
        let Some(KeyAction::Nested(explore)) = leader.get("e") else {
            panic!("expected a Space e explore mapping");
        };
        assert_eq!(
            explore.get("f"),
            Some(&KeyAction::Single(Action::ExploreCommand(
                "follow".to_string()
            )))
        );
        assert_eq!(
            leader.get("f"),
            Some(&KeyAction::Single(Action::FormatDocument))
        );
        assert_eq!(
            leader.get("."),
            Some(&KeyAction::Single(Action::CodeAction))
        );
        let Some(KeyAction::Nested(code)) = leader.get("c") else {
            panic!("expected a Space c code-action mapping");
        };
        assert_eq!(code.get("a"), Some(&KeyAction::Single(Action::CodeAction)));
        assert_eq!(
            code.get("c"),
            Some(&KeyAction::Single(Action::PluginCommand(
                "GitSubmitMessage".to_string()
            )))
        );
        assert_eq!(
            code.get("q"),
            Some(&KeyAction::Single(Action::PluginCommand(
                "GitCancelMessage".to_string()
            )))
        );
        assert_eq!(
            leader.get("r"),
            Some(&KeyAction::Single(Action::StartRename))
        );
        assert_eq!(
            config.keys.insert.get("Ctrl-k"),
            Some(&KeyAction::Single(Action::SignatureHelp))
        );
    }

    #[test]
    fn default_config_maps_command_palette_entrypoints_and_enables_key_hints() {
        let config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();

        assert_eq!(config.show_whats_new, Some(true));
        assert_eq!(config.fetch_release_notes, Some(true));
        assert_eq!(config.persist_inline_history, Some(true));
        assert_eq!(config.wrap_window_navigation, Some(true));
        assert!(known_top_level_field("persist_inline_history"));
        assert!(known_top_level_field("wrap_window_navigation"));
        assert_eq!(
            config.keys.normal.get("F1"),
            Some(&KeyAction::Single(Action::KeyboardShortcuts))
        );
        assert_eq!(
            config.keys.normal.get("Ctrl-Shift-p"),
            Some(&KeyAction::Single(Action::CommandPalette))
        );
        assert_eq!(
            config.keys.normal.get("Alt-x"),
            Some(&KeyAction::Single(Action::CommandPalette))
        );
        assert_eq!(
            config.keys.insert.get("Ctrl-l"),
            Some(&KeyAction::Single(Action::AcceptInlineCompletion))
        );
        let Some(KeyAction::Nested(leader)) = config.keys.normal.get(" ") else {
            panic!("expected a Space leader mapping");
        };
        assert_eq!(
            leader.get("?"),
            Some(&KeyAction::Single(Action::CommandPalette))
        );
        assert_eq!(
            leader.get("s"),
            Some(&KeyAction::Single(Action::OpenStatuslineManager))
        );
        assert_eq!(
            leader.get("P"),
            Some(&KeyAction::Single(Action::ListPlugins))
        );
        assert_eq!(config.key_hints, KeyHintsConfig::default());
        assert!(config.key_hints.enabled);
        assert_eq!(config.key_hints.delay_ms, 250);
    }

    #[test]
    fn markdown_images_mode_loads_defaults_and_recovers_invalid_user_values() {
        let path = Path::new("config.toml");
        for (source, expected, diagnostics) in [
            ("", MarkdownImagesMode::Auto, 0),
            (
                "markdown_images = 'halfblocks'",
                MarkdownImagesMode::Halfblocks,
                0,
            ),
            ("markdown_images = 'off'", MarkdownImagesMode::Off, 0),
            ("markdown_images = 'nope'", MarkdownImagesMode::Auto, 1),
        ] {
            let loaded = Config::load_user_toml(source, path, &[]).unwrap();
            assert_eq!(loaded.config.markdown_images, expected);
            assert_eq!(loaded.diagnostics.len(), diagnostics);
        }
        let defaults = Config::load_user_toml("", path, &[]).unwrap();
        assert_eq!(defaults.config.markdown_image_max_height, 16);
        let loaded = Config::load_user_toml("markdown_image_max_height = 9", path, &[]).unwrap();
        assert_eq!(loaded.config.markdown_image_max_height, 9);
        assert_eq!(loaded.config.markdown_images, MarkdownImagesMode::Auto);
    }

    #[test]
    fn markdown_link_split_focus_loads_defaults_and_recovers_invalid_user_values() {
        let path = Path::new("config.toml");
        for (source, expected, diagnostics) in [
            ("", MarkdownLinkSplitFocus::Source, 0),
            (
                "markdown_link_split_focus = 'target'",
                MarkdownLinkSplitFocus::Target,
                0,
            ),
            (
                "markdown_link_split_focus = 'unknown'",
                MarkdownLinkSplitFocus::Source,
                1,
            ),
        ] {
            let loaded = Config::load_user_toml(source, path, &[]).unwrap();
            assert_eq!(loaded.config.markdown_link_split_focus, expected);
            assert_eq!(loaded.diagnostics.len(), diagnostics);
        }
        assert!(Config::load_user_toml(
            "",
            path,
            &["markdown_link_split_focus = 'unknown'".into()]
        )
        .is_err());
    }

    #[test]
    fn user_config_can_disable_or_delay_key_hints() {
        let config = Config::from_user_toml_with_overrides(
            "[key_hints]\nenabled = false\ndelay_ms = 750\n",
            &[],
        )
        .unwrap();

        assert!(!config.key_hints.enabled);
        assert_eq!(config.key_hints.delay_ms, 750);
    }

    #[test]
    fn update_mode_defaults_to_auto_and_can_be_overridden() {
        let defaults = Config::from_user_toml_with_overrides("", &[]).unwrap();
        assert_eq!(defaults.updates.mode, UpdateMode::Auto);
        assert!(!defaults.updates.language_tools);
        let checked =
            Config::from_user_toml_with_overrides("[updates]\nlanguage_tools = true\n", &[])
                .unwrap();
        assert!(checked.updates.language_tools);

        let config =
            Config::from_user_toml_with_overrides("[updates]\nmode = \"notify\"\n", &[]).unwrap();
        assert_eq!(config.updates.mode, UpdateMode::Notify);

        let config =
            Config::from_user_toml_with_overrides("[updates]\nmode = \"off\"\n", &[]).unwrap();
        assert_eq!(config.updates.mode, UpdateMode::Off);
    }

    #[test]
    fn user_config_controls_completion_sources_and_triggering() {
        let config = Config::from_user_toml_with_overrides(
            r#"
[completion]
auto_trigger = false
min_prefix_length = 3
debounce_ms = 250
buffer_words = false
max_buffer_words = 20
"#,
            &[],
        )
        .unwrap();

        assert!(!config.completion.auto_trigger);
        assert_eq!(config.completion.min_prefix_length, 3);
        assert_eq!(config.completion.debounce_ms, 250);
        assert!(!config.completion.buffer_words);
        assert_eq!(config.completion.max_buffer_words, 20);
    }

    #[test]
    fn signature_help_configuration_accepts_user_settings_and_overrides() {
        let defaults = Config::from_user_toml_with_overrides("", &[]).unwrap();
        assert_eq!(defaults.signature_help, SignatureHelpConfig::default());
        let config = Config::from_user_toml_with_overrides(
            "[signature_help]\nauto_trigger = false\ndebounce_ms = 350\nshow_documentation = false\n",
            &["signature_help.debounce_ms = 75".to_owned()],
        ).unwrap();
        assert!(!config.signature_help.auto_trigger);
        assert!(!config.signature_help.show_documentation);
        assert_eq!(config.signature_help.debounce_ms, 75);
        assert!(known_top_level_field("signature_help"));
    }

    #[test]
    fn copilot_configuration_is_opt_in_and_accepts_overrides() {
        let defaults = Config::from_user_toml_with_overrides("", &[]).unwrap();
        assert!(!defaults.copilot.enabled);
        let config = Config::from_user_toml_with_overrides(
            "[copilot]\nenabled = true\ncommand = 'custom-copilot'\ndebounce_ms = 250\n",
            &[],
        )
        .unwrap();
        assert!(config.copilot.enabled);
        assert_eq!(config.copilot.command, "custom-copilot");
        assert_eq!(config.copilot.debounce_ms, 250);
        assert!(known_top_level_field("copilot"));
    }

    #[test]
    fn default_config_maps_leader_a_to_select_all() {
        let config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();
        let Some(KeyAction::Nested(leader)) = config.keys.normal.get(" ") else {
            panic!("expected a Space leader mapping");
        };

        assert_eq!(
            leader.get("a"),
            Some(&KeyAction::Multiple(vec![
                Action::MoveToTop,
                Action::EnterMode(Mode::VisualLine),
                Action::MoveToBottom,
            ]))
        );
        let Some(KeyAction::Nested(visual_leader)) = config.keys.visual.get(" ") else {
            panic!("expected a visual Space leader mapping");
        };
        assert_eq!(
            visual_leader.get("A"),
            Some(&KeyAction::Single(Action::PluginCommand(
                "Agent".to_string()
            )))
        );
        assert_eq!(
            leader.get("A"),
            Some(&KeyAction::Single(Action::PluginCommand(
                "Agent".to_string()
            )))
        );
    }

    #[test]
    fn default_config_maps_ctrl_w_a_to_agent_open() {
        let config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();
        let Some(KeyAction::Nested(window_commands)) = config.keys.normal.get("Ctrl-w") else {
            panic!("expected a Ctrl-w keymap");
        };

        assert_eq!(
            window_commands.get("a"),
            Some(&KeyAction::Single(Action::PluginCommand(
                "AgentOpen".to_string()
            )))
        );
    }

    #[test]
    fn default_config_maps_ctrl_e_to_neotree_in_normal_and_insert_modes() {
        let config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();

        assert_eq!(
            config.keys.normal.get("Ctrl-e"),
            Some(&KeyAction::Single(Action::PluginCommand(
                "NeoTree".to_string()
            )))
        );
        assert_eq!(
            config.keys.insert.get("Ctrl-e"),
            Some(&KeyAction::Multiple(vec![
                Action::EnterMode(Mode::Normal),
                Action::PluginCommand("NeoTree".to_string()),
            ]))
        );
    }

    #[test]
    fn default_config_maps_alt_a_to_agent_toggle() {
        let config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();

        assert_eq!(
            config.keys.normal.get("Alt-a"),
            Some(&KeyAction::Single(Action::PluginCommand(
                "AgentToggle".to_string()
            )))
        );
        assert!(!config.keys.insert.contains_key("Alt-a"));
    }

    #[test]
    fn default_config_maps_every_agent_header_action_to_a_shortcut() {
        let config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();

        for (shortcut, command) in [
            ("Alt-c", "AgentClear"),
            ("Alt-m", "AgentModel"),
            ("Alt-n", "AgentNew"),
            ("Alt-s", "AgentSessions"),
            ("Alt-w", "AgentClose"),
        ] {
            assert_eq!(
                config.keys.normal.get(shortcut),
                Some(&KeyAction::Single(Action::PluginCommand(
                    command.to_string()
                ))),
                "missing default keymap for {command}"
            );
        }
    }

    #[test]
    fn default_config_enables_project_search() {
        let config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();
        let Some(KeyAction::Nested(leader)) = config.keys.normal.get(" ") else {
            panic!("space should be a keymap");
        };

        assert_eq!(
            leader.get("g"),
            Some(&KeyAction::Single(Action::PluginCommand(
                "ProjectSearch".to_string()
            )))
        );
        assert_eq!(
            config.plugins.get("project_search").map(String::as_str),
            Some("project_search.lua")
        );
        assert!(!config.plugin_permissions.contains_key("project_search"));
        assert_eq!(config.log_file.as_deref(), Some("red.log"));
    }

    #[test]
    fn default_config_enables_session_restore() {
        let config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();

        assert_eq!(
            config.plugins.get("session_restore").map(String::as_str),
            Some("session_restore.lua")
        );
    }

    #[test]
    fn cursor_config_defaults_match_current_behavior() {
        let config: Config = toml::from_str(
            r#"
theme = "theme/nightfox.json"

[keys]
"#,
        )
        .unwrap();

        assert_eq!(config.cursor.normal, CursorShape::Default);
        assert_eq!(config.cursor.insert, CursorShape::SteadyBar);
        assert_eq!(config.cursor.command, CursorShape::Default);
        assert_eq!(config.cursor.search, CursorShape::Default);
        assert_eq!(config.cursor.visual, CursorShape::Default);
        assert_eq!(config.cursor.visual_line, CursorShape::Default);
        assert_eq!(config.cursor.visual_block, CursorShape::Default);
        assert_eq!(config.cursor.waiting, CursorShape::SteadyUnderscore);
    }

    #[test]
    fn cursor_config_accepts_supported_shapes() {
        let config: Config = toml::from_str(
            r#"
theme = "theme/nightfox.json"

[cursor]
normal = "default"
insert = "blinking_block"
command = "steady_block"
search = "blinking_underscore"
visual = "steady_underscore"
visual_line = "blinking_bar"
visual_block = "steady_bar"
waiting = "steady_underscore"

[keys]
"#,
        )
        .unwrap();

        assert_eq!(config.cursor.normal, CursorShape::Default);
        assert_eq!(config.cursor.insert, CursorShape::BlinkingBlock);
        assert_eq!(config.cursor.command, CursorShape::SteadyBlock);
        assert_eq!(config.cursor.search, CursorShape::BlinkingUnderscore);
        assert_eq!(config.cursor.visual, CursorShape::SteadyUnderscore);
        assert_eq!(config.cursor.visual_line, CursorShape::BlinkingBar);
        assert_eq!(config.cursor.visual_block, CursorShape::SteadyBar);
        assert_eq!(config.cursor.waiting, CursorShape::SteadyUnderscore);
    }

    #[test]
    fn cursor_config_rejects_unknown_shapes() {
        let config = toml::from_str::<Config>(
            r#"
theme = "theme/nightfox.json"

[cursor]
waiting = "tiny_triangle"

[keys]
"#,
        );

        assert!(config.is_err());
    }

    #[test]
    fn default_config_documents_cursor_defaults() {
        let config: Config = toml::from_str(include_str!("../default_config.toml")).unwrap();

        assert_eq!(config.cursor.normal, CursorShape::Default);
        assert_eq!(config.cursor.insert, CursorShape::SteadyBar);
        assert_eq!(config.cursor.waiting, CursorShape::SteadyUnderscore);
    }

    #[test]
    fn plugin_process_permissions_default_to_empty() {
        let config: Config = toml::from_str(
            r#"
theme = "theme/nightfox.json"

[keys]
"#,
        )
        .unwrap();

        assert!(config.plugin_permissions.is_empty());
    }

    #[test]
    fn plugin_permissions_accept_process_and_environment_allowlists() {
        let config: Config = toml::from_str(
            r#"
theme = "theme/nightfox.json"

[keys]

[plugin_permissions.project_search]
process = ["rg", "/usr/bin/git"]
inherit_env = ["PROJECT_SEARCH_TOKEN"]
"#,
        )
        .unwrap();

        assert_eq!(
            config.plugin_permissions.get("project_search"),
            Some(&PluginPermissions {
                process: vec!["rg".to_string(), "/usr/bin/git".to_string()],
                inherit_env: vec!["PROJECT_SEARCH_TOKEN".to_string()],
            })
        );
    }

    #[test]
    fn plugin_settings_of_the_user_keep_the_other_defaults() {
        let load =
            |contents| Config::load_user_toml(contents, Path::new("config.toml"), &[]).unwrap();
        let default = load("").config.plugin_config;

        let loaded = load("[plugin_config.mine]\nanswer = 42\n");
        assert!(loaded.diagnostics.is_empty());
        assert_eq!(loaded.config.plugin_config["mine"]["answer"], json!(42));
        for (plugin, settings) in &default {
            assert_eq!(&loaded.config.plugin_config[plugin], settings);
        }

        let loaded = load("[plugin_config.git.signs]\nadd = \"A\"\n");
        let git = &loaded.config.plugin_config["git"];
        assert_eq!(git["signs"]["add"], json!("A"));
        assert_eq!(git["signs"]["change"], default["git"]["signs"]["change"]);
        assert_eq!(git["signs_staged"], default["git"]["signs_staged"]);

        for contents in [
            "plugin_config = 3",
            "[plugin_config]\nlsp_symbols = 3",
            "[plugin_config.lsp_symbols]\nicons = false",
            "[plugin_config.lsp_symbols.icons]\nenabled = \"yes\"",
        ] {
            let loaded = load(contents);
            assert_eq!(loaded.diagnostics.len(), 1, "{contents}");
            assert_eq!(loaded.diagnostics[0].code, "CFG102", "{contents}");
            assert_eq!(loaded.config.plugin_config, default, "{contents}");
        }
    }

    #[test]
    fn a_wrong_kind_of_value_is_always_reported() {
        let fields = [
            "keys",
            "theme",
            "appearance",
            "calm_blood",
            "cursor",
            "revide",
            "plugins",
            "disabled_plugins",
            "plugin_permissions",
            "plugin_config",
            "log_file",
            "mouse_scroll_lines",
            "scrolloff",
            "wrap",
            "markdown_tables",
            "markdown_conceal",
            "markdown_extended_marks",
            "markdown_mermaid",
            "markdown_frontmatter",
            "markdown_math",
            "markdown_images",
            "markdown_image_max_height",
            "markdown_link_split_focus",
            "wrap_window_navigation",
            "relative_line_numbers",
            "breakindent",
            "tabstop",
            "shiftwidth",
            "softtabstop",
            "expandtab",
            "smarttab",
            "shiftround",
            "copyindent",
            "preserveindent",
            "vartabstop",
            "varsofttabstop",
            "sidescroll",
            "sidescrolloff",
            "splash",
            "show_whats_new",
            "fetch_release_notes",
            "updates",
            "persist_inline_history",
            "search",
            "completion",
            "signature_help",
            "copilot",
            "picker",
            "statusline",
            "key_hints",
            "clipboard",
            "lsp",
            "formatting",
            "filetypes",
            "languages",
            "commenting",
            "matchit",
            "editing_model",
            "disable_ai",
            "agent",
            "diagnostics",
            "show_diagnostics",
            "window_borders_ascii",
        ];
        let silent = fields
            .into_iter()
            .filter(|field| {
                assert!(known_top_level_field(field));
                ["3.5", "\"no such value\"", "[[1]]", "true"]
                    .iter()
                    .all(|value| {
                        Config::load_user_toml(
                            &format!("{field} = {value}"),
                            Path::new("config.toml"),
                            &[],
                        )
                        .unwrap()
                        .diagnostics
                        .is_empty()
                    })
            })
            .collect::<Vec<_>>();
        assert_eq!(silent, [] as [&str; 0]);
    }

    #[test]
    fn picker_icons_are_a_known_setting() {
        let contents = "[picker.icons]\nstyle = \"ascii\"\ncolor = false\n";
        let loaded = Config::load_user_toml(contents, Path::new("config.toml"), &[]).unwrap();
        assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
        assert_eq!(loaded.config.picker.icons.style, PickerIconStyle::Ascii);
        assert!(!loaded.config.picker.icons.color);
    }

    #[test]
    fn plugin_config_accepts_nested_settings_and_cli_overrides() {
        let config = Config::from_toml_with_overrides(
            r#"
theme = "theme/nightfox.json"

[keys]

[plugin_config.lsp_symbols.icons]
enabled = true

[plugin_config.lsp_symbols.icons.overrides]
struct = "S"
enum = "E"
"#,
            &[
                r#"plugin_config.lsp_symbols.icons.enabled = false"#.to_string(),
                r#"plugin_config.lsp_symbols.icons.overrides.enum = "enum-icon""#.to_string(),
            ],
        )
        .unwrap();

        let icons = &config.plugin_config["lsp_symbols"]["icons"];
        assert_eq!(icons["enabled"], json!(false));
        assert_eq!(icons["overrides"]["struct"], json!("S"));
        assert_eq!(icons["overrides"]["enum"], json!("enum-icon"));
    }

    #[test]
    fn test_lsp_config_accepts_additional_servers() {
        let config: Config = toml::from_str(
            r#"
theme = "theme/nightfox.json"

[keys]

[lsp]
enabled = true
format_on_save = true

[lsp.servers.typescript]
command = "typescript-language-server"
args = ["--stdio"]
language_id = "typescript"
file_extensions = ["ts", "tsx"]
root_markers = ["package.json", ".git"]
workspace_name = "frontend"
"#,
        )
        .unwrap();

        let server = config.lsp.servers.get("typescript").unwrap();
        assert!(config.lsp.format_on_save);
        assert!(config.lsp.servers.contains_key("rust"));
        assert_eq!(server.command, "typescript-language-server");
        assert_eq!(server.args, vec!["--stdio"]);
        assert_eq!(server.language_id, "typescript");
        assert_eq!(server.file_extensions, vec!["ts", "tsx"]);
        assert_eq!(server.documents()[0].language_id, "typescript");
        assert_eq!(server.documents()[0].file_extensions, vec!["ts", "tsx"]);
        assert_eq!(server.root_markers, vec!["package.json", ".git"]);
        assert_eq!(server.workspace_name.as_deref(), Some("frontend"));
    }

    #[test]
    fn formatting_defaults_to_on_for_missing_fields_and_files() {
        assert!(Config::default().formatting.on_paste);
        assert!(Config::default().formatting.on_save);
        assert!(Config::default().formatting.trim_trailing_whitespace);
        assert_eq!(
            Config::default()
                .formatting
                .trim_trailing_whitespace_exclude,
            ["gitcommit", "markdown"]
        );
        let formatting = toml::from_str::<FormattingConfig>("").unwrap();
        assert!(formatting.on_paste);
        assert!(formatting.on_save);
        let config: Config = toml::from_str("theme = \"red.json\"\n[keys]").unwrap();
        assert!(config.formatting.on_paste);
        assert!(config.formatting.on_save);
        let config: Config = toml::from_str(assets::DEFAULT_CONFIG).unwrap();
        assert!(config.formatting.on_paste);
        assert!(config.formatting.on_save);
        assert_eq!(config.formatting.provider, FormattingProvider::Auto);

        let directory = tempfile::tempdir().unwrap();
        let loaded = Config::load_user_file(&directory.path().join("missing.toml"), &[]).unwrap();
        assert!(loaded.is_clean());
        assert!(loaded.config.formatting.on_paste);
        assert!(loaded.config.formatting.on_save);
    }

    #[test]
    fn formatting_on_paste_can_be_disabled_and_overridden() {
        let loaded = Config::load_user_toml(
            "[formatting]\non_paste = false",
            Path::new("/tmp/config.toml"),
            &["formatting.on_paste = true".to_string()],
        )
        .unwrap();

        assert!(loaded.is_clean());
        assert!(loaded.config.formatting.on_paste);
    }

    #[test]
    fn formatting_on_save_resolves_each_config_layer() {
        let cases = [
            ("", vec![], true),
            ("[formatting]\nprovider = \"lsp\"", vec![], true),
            ("[formatting]\non_save = false", vec![], false),
            ("[lsp]\nformat_on_save = false", vec![], false),
            ("[lsp]\nformat_on_save = true", vec![], true),
            (
                "[lsp]\nformat_on_save = true\n[formatting]\non_save = false",
                vec![],
                false,
            ),
            (
                "[lsp]\nformat_on_save = false\n[formatting]\non_save = true",
                vec![],
                true,
            ),
            (
                "[formatting]\non_save = false",
                vec!["lsp.format_on_save = true"],
                true,
            ),
            (
                "[lsp]\nformat_on_save = true",
                vec!["formatting.on_save = false"],
                false,
            ),
            (
                "",
                vec!["lsp.format_on_save = true\nformatting.on_save = false"],
                false,
            ),
            (
                "",
                vec!["lsp.format_on_save = false\nformatting.on_save = true"],
                true,
            ),
            (
                "",
                vec!["formatting.on_save = false", "lsp.format_on_save = true"],
                true,
            ),
            (
                "",
                vec!["formatting.on_save = true", "lsp.format_on_save = false"],
                false,
            ),
            (
                "[lsp]\nformat_on_save = false",
                vec!["formatting.provider = \"external\""],
                false,
            ),
        ];
        for (source, overrides, expected) in cases {
            let overrides = overrides.into_iter().map(str::to_owned).collect::<Vec<_>>();
            let loaded =
                Config::load_user_toml(source, Path::new("/tmp/config.toml"), &overrides).unwrap();
            assert!(loaded.is_clean(), "{source:?}: {:?}", loaded.diagnostics);
            assert_eq!(loaded.config.formatting.on_save, expected, "{source:?}");

            let source = format!("theme = \"red.json\"\n[keys]\n{source}");
            let strict = Config::from_toml_with_overrides(&source, &overrides).unwrap();
            assert_eq!(strict.formatting.on_save, expected, "{source:?}");
            let roundtrip: Config = toml::from_str(&toml::to_string(&strict).unwrap()).unwrap();
            assert_eq!(roundtrip.formatting.on_save, expected, "{source:?}");
        }
    }

    #[test]
    fn invalid_formatting_settings_keep_their_original_diagnostics() {
        for (source, expected_path) in [
            ("[formatting]\non_save = \"no\"", "formatting.on_save"),
            ("[lsp]\nformat_on_save = \"no\"", "lsp.format_on_save"),
            (
                "formatting = false\n[lsp]\nformat_on_save = false",
                "formatting",
            ),
        ] {
            let loaded =
                Config::load_user_toml(source, Path::new("/tmp/config.toml"), &[]).unwrap();
            assert_eq!(loaded.diagnostics.len(), 1, "{source:?}");
            assert_eq!(loaded.diagnostics[0].path, expected_path);
            assert!(loaded.diagnostics[0].line.is_some());
            assert!(Config::load_user_toml(
                "",
                Path::new("/tmp/config.toml"),
                &[source.to_string()],
            )
            .is_err());
        }
    }

    #[test]
    fn formatting_config_accepts_external_language_formatter() {
        let config: Config = toml::from_str(
            r#"
theme = "theme/nightfox.json"

[keys]

[formatting]
on_save = true
provider = "external"

[languages.python]
extensions = ["py"]

[languages.python.formatter]
name = "Black"
command = "black"
args = ["--quiet", "--stdin-filename", "{file}", "-"]
root_markers = ["pyproject.toml", ".git"]

[languages.python.formatter.env]
BLACK_CACHE_DIR = "{workspace}/.cache/black"
"#,
        )
        .unwrap();

        assert!(config.formatting.on_save);
        assert_eq!(config.formatting.provider, FormattingProvider::External);
        let formatter = config.languages["python"].formatter.as_ref().unwrap();
        assert_eq!(formatter.name, "Black");
        assert_eq!(formatter.command, "black");
        assert_eq!(
            formatter.args,
            ["--quiet", "--stdin-filename", "{file}", "-"]
        );
        assert_eq!(formatter.root_markers, ["pyproject.toml", ".git"]);
        assert_eq!(formatter.env["BLACK_CACHE_DIR"], "{workspace}/.cache/black");
    }

    #[test]
    fn test_lsp_config_accepts_document_selectors() {
        let config: Config = toml::from_str(
            r#"
theme = "theme/nightfox.json"

[keys]

[lsp.servers.web]
command = "typescript-language-server"
args = ["--stdio"]
root_markers = ["package.json", ".git"]

[[lsp.servers.web.documents]]
language_id = "typescript"
file_extensions = ["ts"]

[[lsp.servers.web.documents]]
language_id = "javascript"
file_extensions = ["js"]
"#,
        )
        .unwrap();

        let server = config.lsp.servers.get("web").unwrap();
        assert_eq!(server.language_id, "");
        assert_eq!(server.file_extensions, Vec::<String>::new());
        assert_eq!(
            server.documents(),
            vec![
                LanguageDocumentConfig {
                    language_id: "typescript".to_string(),
                    file_extensions: vec!["ts".to_string()],
                    filenames: Vec::new(),
                },
                LanguageDocumentConfig {
                    language_id: "javascript".to_string(),
                    file_extensions: vec!["js".to_string()],
                    filenames: Vec::new(),
                },
            ]
        );
    }

    #[test]
    fn invalid_tab_widths_report_config_errors_and_preserve_other_settings() {
        let loaded = Config::load_user_toml(
            "tabstop = 0\nvarsofttabstop = [4, 0]\nshiftwidth = 2",
            Path::new("config.toml"),
            &[],
        )
        .unwrap();
        assert_eq!(loaded.config.indentation.shiftwidth, Some(2));
        assert_eq!(loaded.config.indentation.tabstop, None);
        assert_eq!(loaded.config.indentation.varsofttabstop, None);
        for option in ["tabstop", "varsofttabstop"] {
            assert!(loaded.diagnostics.iter().any(|d| d.path == option));
        }
    }

    #[test]
    fn unified_language_configuration_supports_filenames_aliases_grammar_and_lsp_settings() {
        let loaded = Config::load_user_toml(
            r##"
[languages.buildspec]
extensions = ["build"]
filenames = ["Buildfile"]
aliases = ["build-script"]
comment = "# %s"
indent_width = 2

[languages.buildspec.grammar]
builtin = "rust"
textobjects = ["queries/buildspec/textobjects.scm"]

[languages.buildspec.lsp]
command = "build-language-server"
args = ["--stdio"]
root_markers = ["Buildfile"]

[languages.buildspec.lsp.settings.build]
validate = true
"##,
            Path::new("/tmp/config.toml"),
            &[],
        )
        .unwrap();
        let definition = loaded.config.languages.get("buildspec").unwrap();

        assert_eq!(definition.extensions, ["build"]);
        assert_eq!(definition.filenames, ["Buildfile"]);
        assert_eq!(definition.aliases, ["build-script"]);
        assert_eq!(definition.comment.as_deref(), Some("# %s"));
        assert_eq!(definition.indent_width, Some(2));
        assert_eq!(
            definition
                .grammar
                .as_ref()
                .and_then(|grammar| grammar.builtin.as_deref()),
            Some("rust")
        );
        assert_eq!(
            definition.grammar.as_ref().unwrap().textobjects,
            [PathBuf::from("queries/buildspec/textobjects.scm")]
        );
        assert_eq!(
            definition
                .lsp
                .as_ref()
                .and_then(|lsp| lsp.settings.as_ref()),
            Some(&json!({ "build": { "validate": true } }))
        );
    }

    #[test]
    fn invalid_language_definition_does_not_quarantine_other_languages() {
        let loaded = Config::load_user_toml(
            r#"
[languages.valid]
extensions = ["ok"]

[languages.invalid]
indent_width = "not a number"
"#,
            Path::new("/tmp/config.toml"),
            &[],
        )
        .unwrap();

        assert!(loaded.config.languages.contains_key("valid"));
        assert!(!loaded.config.languages.contains_key("invalid"));
        assert!(loaded
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.path == "languages.invalid"));
    }

    #[test]
    fn language_local_lsp_and_commenting_preserve_explicit_legacy_overrides() {
        let mut loaded = Config::load_user_toml(
            r##"
[commenting.languages]
custom = "// %s"

[lsp.servers.custom]
command = "explicit-server"
language_id = "custom"
file_extensions = ["old"]

[languages.custom]
extensions = ["new"]
filenames = ["Customfile"]
comment = "# %s"

[languages.custom.lsp]
command = "generated-server"
"##,
            Path::new("/tmp/config.toml"),
            &[],
        )
        .unwrap();
        let explicit_servers = loaded.explicit_language_server_names();
        let explicit_comments = loaded.explicit_comment_language_names();
        loaded
            .config
            .apply_language_definitions(&explicit_servers, &explicit_comments)
            .unwrap();

        assert_eq!(loaded.config.commenting.languages["custom"], "// %s");
        let server = loaded.config.lsp.servers.get("custom").unwrap();
        assert_eq!(server.command, "explicit-server");
        assert_eq!(server.documents().len(), 1);
        assert_eq!(server.documents()[0].file_extensions, ["new", "old"]);
        assert_eq!(server.documents()[0].filenames, ["Customfile"]);
    }

    #[test]
    fn language_local_lsp_recovers_from_a_quarantined_explicit_server() {
        let mut loaded = Config::load_user_toml(
            r#"
[lsp.servers.custom]
command = ["invalid"]

[languages.custom]
extensions = ["custom"]

[languages.custom.lsp]
command = "generated-server"
"#,
            Path::new("/tmp/config.toml"),
            &[],
        )
        .unwrap();

        assert!(!loaded.config.lsp.servers.contains_key("custom"));
        let explicit_servers = loaded.explicit_language_server_names();
        let explicit_comments = loaded.explicit_comment_language_names();
        assert!(!explicit_servers.contains("custom"));
        loaded
            .config
            .apply_language_definitions(&explicit_servers, &explicit_comments)
            .unwrap();

        assert_eq!(
            loaded.config.lsp.servers["custom"].command,
            "generated-server"
        );
        assert!(loaded
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.path == r#"lsp.servers["custom"]"#));
    }

    #[test]
    fn language_local_settings_preserve_explicit_command_line_overrides() {
        let mut loaded = Config::load_user_toml(
            r##"
[languages.custom]
extensions = ["new"]
comment = "# %s"

[languages.custom.lsp]
command = "generated-server"
"##,
            Path::new("/tmp/config.toml"),
            &[
                r#"lsp.servers.custom = { command = "override-server", language_id = "custom", file_extensions = ["old"] }"#.to_string(),
                r#"commenting.languages.custom = "// %s""#.to_string(),
            ],
        )
        .unwrap();
        let explicit_servers = loaded.explicit_language_server_names();
        let explicit_comments = loaded.explicit_comment_language_names();
        loaded
            .config
            .apply_language_definitions(&explicit_servers, &explicit_comments)
            .unwrap();

        assert_eq!(loaded.config.commenting.languages["custom"], "// %s");
        let server = loaded.config.lsp.servers.get("custom").unwrap();
        assert_eq!(server.command, "override-server");
        assert_eq!(server.documents()[0].file_extensions, ["new", "old"]);
    }

    #[test]
    fn lsp_initialization_options_and_settings_survive_configuration_round_trips() {
        let config = Config::from_user_toml_with_overrides(
            r#"
[lsp.servers.custom]
command = "custom-lsp"
language_id = "custom"
file_extensions = ["custom"]

[lsp.servers.custom.initialization_options]
mode = "strict"

[lsp.servers.custom.settings.custom]
validation = true
"#,
            &[],
        )
        .unwrap();
        let serialized = toml::to_string(&config).unwrap();
        let round_trip: Config = toml::from_str(&serialized).unwrap();
        let server = round_trip.lsp.servers.get("custom").unwrap();

        assert_eq!(
            server.initialization_options,
            Some(json!({ "mode": "strict" }))
        );
        assert_eq!(
            server.settings,
            Some(json!({ "custom": { "validation": true } }))
        );
    }
}
