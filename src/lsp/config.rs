//! Language-server launch defaults, document selectors and TOML representation.

use std::collections::HashMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{json, Value};

pub(crate) const PYTHON_EXTENSIONS: &[&str] = &["py", "pyw", "pyi"];
pub(crate) const BLOOD_EXTENSIONS: &[&str] = &["blood"];

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
/// Language-server subsystem configuration.
pub struct LspConfig {
    /// Master switch for all language-server activity.
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    /// Legacy alias for formatting.on_save, normalized by the config loaders.
    #[serde(default)]
    pub format_on_save: bool,
    /// Named language-server launch and routing definitions.
    #[serde(
        default = "default_language_servers",
        deserialize_with = "deserialize_language_servers"
    )]
    pub servers: HashMap<String, LanguageServerConfig>,
    /// Profile-selected launches keyed by server and project. Selectors stay on
    /// the original server, so overrides never cause a second attachment.
    #[serde(skip)]
    pub project_servers: HashMap<String, LanguageServerConfig>,
    /// Ordered profile attachments. An empty list disables this route.
    #[serde(skip)]
    pub profile_servers: HashMap<String, Vec<String>>,
}

fn enabled_by_default() -> bool {
    true
}

impl Default for LspConfig {
    fn default() -> Self {
        Self {
            enabled: enabled_by_default(),
            format_on_save: false,
            servers: default_language_servers(),
            project_servers: HashMap::new(),
            profile_servers: HashMap::new(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
/// Launch, routing, and initialization settings for one language server.
pub struct LanguageServerConfig {
    /// Executable launched without a shell.
    pub command: String,
    /// Command arguments.
    #[serde(default)]
    pub args: Vec<String>,
    /// Legacy single-document-selector language identifier.
    #[serde(default)]
    pub language_id: String,
    /// Legacy single-document-selector extensions.
    #[serde(default)]
    pub file_extensions: Vec<String>,
    /// Legacy single-document-selector exact file names.
    #[serde(default)]
    pub filenames: Vec<String>,
    /// Preferred set of document selectors sharing this server.
    #[serde(default)]
    pub documents: Vec<LanguageDocumentConfig>,
    /// Files or directories searched upward to select a workspace root.
    #[serde(default)]
    pub root_markers: Vec<String>,
    /// Environment additions supplied only to the server process.
    #[serde(default)]
    pub env: HashMap<String, String>,
    /// JSON passed as LSP initialization options.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_toml_compatible_json"
    )]
    pub initialization_options: Option<Value>,
    /// JSON settings returned to server `workspace/configuration` requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<Value>,
    /// Optional display name reported for the workspace folder.
    pub workspace_name: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
/// Language identifier and extensions routed to a server.
pub struct LanguageDocumentConfig {
    /// LSP language identifier.
    pub language_id: String,
    /// File extensions, with or without leading dots.
    #[serde(default)]
    pub file_extensions: Vec<String>,
    /// Case-sensitive exact file names routed independently of extensions.
    #[serde(default)]
    pub filenames: Vec<String>,
}

fn serialize_toml_compatible_json<S>(
    value: &Option<Value>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    let mut value = value.clone();
    if let Some(value) = &mut value {
        remove_json_nulls(value);
    }
    value.serialize(serializer)
}

fn remove_json_nulls(value: &mut Value) {
    match value {
        Value::Object(values) => {
            values.retain(|_, value| !value.is_null());
            for value in values.values_mut() {
                remove_json_nulls(value);
            }
        }
        Value::Array(values) => {
            values.retain(|value| !value.is_null());
            for value in values {
                remove_json_nulls(value);
            }
        }
        _ => {}
    }
}

impl LanguageServerConfig {
    /// Returns normalized selectors, adapting the legacy single-selector fields.
    pub fn documents(&self) -> Vec<LanguageDocumentConfig> {
        if !self.documents.is_empty() {
            return self.documents.clone();
        }

        if self.language_id.is_empty()
            || (self.file_extensions.is_empty() && self.filenames.is_empty())
        {
            return Vec::new();
        }

        vec![LanguageDocumentConfig {
            language_id: self.language_id.clone(),
            file_extensions: self.file_extensions.clone(),
            filenames: self.filenames.clone(),
        }]
    }
}

/// Returns Red's embedded language-server definitions.
pub fn default_language_servers() -> HashMap<String, LanguageServerConfig> {
    HashMap::from([
        (
            "rust".to_string(),
            LanguageServerConfig {
                command: "rust-analyzer".to_string(),
                args: vec!["-v".to_string()],
                language_id: "rust".to_string(),
                file_extensions: vec!["rs".to_string()],
                filenames: Vec::new(),
                documents: Vec::new(),
                root_markers: vec!["Cargo.toml".to_string(), ".git".to_string()],
                env: HashMap::new(),
                initialization_options: Some(rust_analyzer_initialization_options()),
                settings: None,
                workspace_name: Some("red".to_string()),
            },
        ),
        (
            "husk".to_string(),
            LanguageServerConfig {
                command: std::env::current_exe()
                    .map(|path| path.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| "red".to_string()),
                args: vec!["husk".to_string(), "lsp".to_string(), "--stdio".to_string()],
                language_id: String::new(),
                file_extensions: Vec::new(),
                filenames: Vec::new(),
                documents: vec![document("husk", &["hk", "husk"])],
                root_markers: vec!["Husk.toml".to_string(), ".git".to_string()],
                env: HashMap::new(),
                initialization_options: Some(json!({
                    "looseSemanticProfile": "legacyJavaScript",
                    "useLanguageHost": true,
                    "declarations":[crate::assets::host_declarations(husk::SemanticProfile::LegacyJavaScript)]
                })),
                settings: None,
                workspace_name: Some("husk".to_string()),
            },
        ),
        (
            "fish".to_string(),
            server(
                "fish-lsp",
                &["start"],
                &[document("fish", &["fish"])],
                &["config.fish", ".git"],
            ),
        ),
        (
            "python".to_string(),
            server(
                "pyright-langserver",
                &["--stdio"],
                &[document("python", PYTHON_EXTENSIONS)],
                &[
                    "pyrightconfig.json",
                    "pyproject.toml",
                    "setup.cfg",
                    "setup.py",
                    "requirements.txt",
                    "Pipfile",
                    "uv.lock",
                    ".git",
                ],
            ),
        ),
        (
            "blood".to_string(),
            server(
                "blood",
                &["lsp"],
                &[document("blood", BLOOD_EXTENSIONS)],
                &["workspace.blood", "package.blood"],
            ),
        ),
        (
            "typescript".to_string(),
            server(
                "typescript-language-server",
                &["--stdio"],
                &[
                    document("typescript", &["ts"]),
                    document("typescriptreact", &["tsx"]),
                    document("javascript", &["js", "mjs", "cjs"]),
                    document("javascriptreact", &["jsx"]),
                ],
                &["package.json", "tsconfig.json", "jsconfig.json", ".git"],
            ),
        ),
        (
            "markdown".to_string(),
            server(
                "marksman",
                &["server"],
                &[document("markdown", &["md", "markdown"])],
                &[".marksman.toml", ".git"],
            ),
        ),
        (
            "json".to_string(),
            server(
                "vscode-json-language-server",
                &["--stdio"],
                &[document("json", &["json"])],
                &["package.json", ".git"],
            ),
        ),
        (
            "toml".to_string(),
            server(
                "taplo",
                &["lsp", "stdio"],
                &[document("toml", &["toml"])],
                &["taplo.toml", "Cargo.toml", ".git"],
            ),
        ),
        (
            "yaml".to_string(),
            server(
                "yaml-language-server",
                &["--stdio"],
                &[document("yaml", &["yaml", "yml"])],
                &[".git"],
            ),
        ),
        (
            "lua".to_string(),
            server(
                "lua-language-server",
                &[],
                &[document("lua", &["lua"])],
                &[
                    "red-plugin.toml",
                    ".luarc.json",
                    ".luarc.jsonc",
                    ".luacheckrc",
                    ".stylua.toml",
                    ".git",
                ],
            ),
        ),
    ])
}

fn server(
    command: &str,
    args: &[&str],
    documents: &[LanguageDocumentConfig],
    root_markers: &[&str],
) -> LanguageServerConfig {
    LanguageServerConfig {
        command: command.to_string(),
        args: args.iter().map(|arg| arg.to_string()).collect(),
        language_id: String::new(),
        file_extensions: Vec::new(),
        filenames: Vec::new(),
        documents: documents.to_vec(),
        root_markers: root_markers
            .iter()
            .map(|marker| marker.to_string())
            .collect(),
        env: HashMap::new(),
        initialization_options: None,
        settings: None,
        workspace_name: None,
    }
}

pub(crate) fn document(language_id: &str, file_extensions: &[&str]) -> LanguageDocumentConfig {
    LanguageDocumentConfig {
        language_id: language_id.to_string(),
        file_extensions: file_extensions
            .iter()
            .map(|extension| extension.to_string())
            .collect(),
        filenames: Vec::new(),
    }
}

fn deserialize_language_servers<'de, D>(
    deserializer: D,
) -> Result<HashMap<String, LanguageServerConfig>, D::Error>
where
    D: Deserializer<'de>,
{
    let user_servers = HashMap::<String, LanguageServerConfig>::deserialize(deserializer)?;
    let mut servers = default_language_servers();
    servers.extend(user_servers);
    Ok(servers)
}

/// Returns Red's default rust-analyzer initialization options.
pub fn rust_analyzer_initialization_options() -> Value {
    json!({
      "restartServerOnConfigChange": false,
      "showUnlinkedFileNotification": true,
      "showRequestFailedErrorNotification": true,
      "showDependenciesExplorer": true,
      "testExplorer": false,
      "initializeStopped": false,
      "runnables": {
        "extraEnv": null,
        "problemMatcher": [
          "$rustc"
        ],
        "askBeforeUpdateTest": true,
        "command": null,
        "extraArgs": [],
        "extraTestBinaryArgs": [
          "--show-output"
        ]
      },
      "statusBar": {
        "clickAction": "openLogs",
        "showStatusBar": {
          "documentSelector": [
            {
              "language": "rust"
            },
            {
              "pattern": "**/Cargo.toml"
            },
            {
              "pattern": "**/Cargo.lock"
            }
          ]
        }
      },
      "server": {
        "path": null,
        "extraEnv": null
      },
      "trace": {
        "server": "verbose",
        "extension": false
      },
      "debug": {
        "engine": "auto",
        "sourceFileMap": {
          "/rustc/<id>": "${env:USERPROFILE}/.rustup/toolchains/<toolchain-id>/lib/rustlib/src/rust"
        },
        "openDebugPane": false,
        "buildBeforeRestart": false,
        "engineSettings": {}
      },
      "typing": {
        "continueCommentsOnNewline": true,
        "excludeChars": "|<"
      },
      "diagnostics": {
        "previewRustcOutput": false,
        "useRustcErrorCode": false,
        "disabled": [],
        "enable": true,
        "experimental": {
          "enable": false
        },
        "remapPrefix": {},
      }
    })
}
