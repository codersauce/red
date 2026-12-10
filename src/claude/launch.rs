//! Restricted CLI launch and bounded, cancellation-safe stream-json framing.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use tempfile::NamedTempFile;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::timeout,
};

use crate::{
    agent_backend::types::{EffortOption, ModelInfo, ModelOption, ModelSelection},
    agent_tools::{
        dispatch::{tool_definitions, INSTRUCTIONS, NATIVE_GUIDANCE},
        presentation::label,
    },
    preferences::WorkspaceMode,
    private_storage, utils,
};

pub(crate) const MINIMUM_VERSION: &str = "2.1.322";
pub(super) const SETUP_TIMEOUT: Duration = Duration::from_secs(30);
const FRAME_LIMIT: usize = 8 * 1024 * 1024;

pub(crate) fn supported(version: &str) -> bool {
    version
        .split_whitespace()
        .next()
        .and_then(|word| semver::Version::parse(word).ok())
        .is_some_and(|version| version >= semver::Version::parse(MINIMUM_VERSION).unwrap())
}

#[derive(Clone)]
pub(super) struct Launch {
    pub mode: WorkspaceMode,
    pub command: String,
    pub config_dir: Option<PathBuf>,
    pub locks: PathBuf,
    pub allow_sensitive_paths: bool,
}

impl Launch {
    pub fn new(command: Option<&str>, allow_sensitive_paths: bool) -> Self {
        Self {
            mode: WorkspaceMode::EditorOnly,
            command: command.unwrap_or("claude").into(),
            locks: crate::config::Config::path("agent/claude-locks"),
            config_dir: std::env::var_os("CLAUDE_CONFIG_DIR")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| utils::home_dir().map(|home| home.join(".claude"))),
            allow_sensitive_paths,
        }
    }

    pub fn entrypoint(&self) -> &'static str {
        if self.mode != WorkspaceMode::EditorOnly {
            "red-native"
        } else {
            "red"
        }
    }

    /// Never pass the entire user settings file or load project customizations.
    fn user_settings(&self, cwd: &Path, native: bool) -> Result<Value> {
        let Some(dir) = &self.config_dir else {
            return Ok(json!({}));
        };
        ensure!(dir.is_absolute(), "CLAUDE_CONFIG_DIR must be absolute");
        let project = cwd.join(".claude");
        if let (Ok(project), Ok(dir)) = (project.canonicalize(), dir.canonicalize()) {
            ensure!(
                dir != project,
                "Claude user settings must be outside the project's .claude directory"
            );
        }
        let path = dir.join("settings.json");
        let Some(mut source) =
            private_storage::read_json::<Value>(&path, "Claude user settings", 1024 * 1024)
                .context("Cannot read Claude Code user settings")?
        else {
            return Ok(json!({}));
        };
        let mut settings = json!({});
        for key in ["apiKeyHelper", "env", "model"] {
            if let Some(value) = source.get_mut(key) {
                settings[key] = value.take();
            }
        }
        if native {
            for key in ["allow", "ask", "deny"] {
                let Some(rules) = source["permissions"].get(key) else {
                    continue;
                };
                let mut bash = Vec::new();
                for rule in rules.as_array().context("Invalid Claude permission list")? {
                    let rule = rule
                        .as_str()
                        .context("Invalid Claude permission rule")?
                        .trim();
                    if rule == "Bash" || (rule.starts_with("Bash(") && rule.ends_with(')')) {
                        bash.push(rule);
                    } else if rule == "*" && key != "allow" {
                        bash.push("Bash");
                    }
                }
                if !bash.is_empty() {
                    settings["permissions"][key] = json!(bash);
                }
            }
        }
        Ok(settings)
    }

    fn settings(&self, cwd: &Path, native: bool) -> Result<Option<NamedTempFile>> {
        let mut settings = self.user_settings(cwd, native)?;
        if native && self.mode == WorkspaceMode::AskEveryTime {
            // Manual mode alone auto-approves some read-only commands.
            settings["permissions"]["ask"] = json!(["Bash"]);
            settings["permissions"]
                .as_object_mut()
                .unwrap()
                .remove("allow");
        }
        if settings.as_object().unwrap().is_empty() {
            return Ok(None);
        }
        // --settings also accepts inline JSON. A private file keeps secrets
        // out of the process listing and is removed when the worker exits.
        let mut file = tempfile::Builder::new().suffix(".json").tempfile()?;
        serde_json::to_writer(&mut file, &settings)?;
        Ok(Some(file))
    }

    pub async fn start(
        &self,
        cwd: &Path,
        conversation: Option<(&str, bool)>,
        model: Option<&ModelSelection>,
    ) -> Result<Process> {
        let executable = utils::find_executable(&self.command)
            .context("Claude Code was not found. Install it and run `claude auth login`.")?;
        let version = Command::new(&executable)
            .arg("--version")
            .kill_on_drop(true)
            .output()
            .await
            .context("Cannot check the Claude Code version")?;
        ensure!(
            version.status.success() && supported(&String::from_utf8_lossy(&version.stdout)),
            "Red requires Claude Code {MINIMUM_VERSION} or newer. Update Claude Code and retry."
        );
        let native = self.mode != WorkspaceMode::EditorOnly && conversation.is_some();
        let settings = self.settings(cwd, native)?;
        let tools = tool_definitions();
        let names = tools
            .as_array()
            .unwrap()
            .iter()
            .map(|t| format!("mcp__red__{}", t["name"].as_str().unwrap()))
            .collect::<Vec<_>>();
        let mut command = Command::new(executable);
        command
            .current_dir(cwd)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env(
                "CLAUDE_CODE_ENTRYPOINT",
                if native { self.entrypoint() } else { "red" },
            )
            .env("ENABLE_TOOL_SEARCH", "false")
            .args([
                "-p",
                "--verbose",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--include-partial-messages",
                "--replay-user-messages",
                "--restricted",
                "--strict-mcp-config",
                "--disable-slash-commands",
                "--permission-mode",
                if native { "manual" } else { "dontAsk" },
                "--tools",
                if native { "Bash" } else { "" },
                "--allowedTools",
                &names.join(","),
                "--system-prompt",
                if native {
                    NATIVE_GUIDANCE
                } else {
                    INSTRUCTIONS
                },
            ]);
        if native {
            command.args(["--permission-prompt-tool", "stdio"]);
        }
        if let Some(file) = &settings {
            command.arg("--settings").arg(file.path());
        }
        match conversation {
            Some((id, resume)) => {
                command
                    .arg(if resume { "--resume" } else { "--session-id" })
                    .arg(id);
            }
            None => {
                command.arg("--no-session-persistence");
            }
        }
        if let Some(model) = model {
            validate_model(model)?;
            if model.model != "default" {
                command.arg("--model").arg(&model.model);
            }
            if let Some(effort) = &model.effort {
                command.arg("--effort").arg(effort);
            }
        }
        let mut child = command.spawn().context("Cannot start Claude Code")?;
        Ok(Process {
            output: BufReader::new(child.stdout.take().unwrap()),
            input: child.stdin.take().unwrap(),
            partial: vec![],
            _settings: settings,
            child,
            tools,
            native,
            names,
        })
    }
}

pub(super) fn validate_model(choice: &ModelSelection) -> Result<()> {
    ensure!(
        !choice.model.is_empty()
            && !choice.model.starts_with('-')
            && choice.model.len() <= 256
            && !choice.model.chars().any(char::is_control),
        "Invalid Claude model"
    );
    if let Some(effort) = &choice.effort {
        ensure!(
            matches!(effort.as_str(), "low" | "medium" | "high" | "xhigh" | "max"),
            "Unsupported Claude reasoning effort"
        );
    }
    Ok(())
}

pub(super) struct Process {
    pub child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    partial: Vec<u8>,
    _settings: Option<NamedTempFile>,
    pub native: bool,
    tools: Value,
    names: Vec<String>,
}

impl Process {
    pub async fn write(&mut self, payload: Value) -> Result<()> {
        let mut data = serde_json::to_vec(&payload)?;
        ensure!(
            data.len() < FRAME_LIMIT,
            "Claude input exceeds the frame limit"
        );
        data.push(b'\n');
        timeout(SETUP_TIMEOUT, self.input.write_all(&data))
            .await
            .context("Claude input timed out")??;
        Ok(())
    }
    /// read_until retains partial bytes across select! cancellations.
    pub async fn read(&mut self) -> Result<Value> {
        let remaining = FRAME_LIMIT - self.partial.len();
        let n = (&mut self.output)
            .take(remaining as u64)
            .read_until(b'\n', &mut self.partial)
            .await?;
        ensure!(
            n != 0,
            "Claude Code disconnected. Check sign-in with claude auth status."
        );
        ensure!(
            self.partial.last() == Some(&b'\n'),
            "Incomplete or oversized Claude frame"
        );
        let result =
            serde_json::from_slice(&self.partial).context("Invalid Claude stream-json response");
        self.partial.clear();
        result
    }
    pub async fn control(&mut self, id: &str, request: Value) -> Result<()> {
        self.write(json!({"type":"control_request","request_id":id,"request":request}))
            .await
    }
    pub async fn mcp_reply(&mut self, id: &str, rpc_id: &Value, result: Value) -> Result<()> {
        let payload = if rpc_id.is_null() {
            json!({})
        } else {
            json!({"mcp_response":{"jsonrpc":"2.0","id":rpc_id,"result":result}})
        };
        self.write(json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":payload}})).await
    }
    /// Handle discovery at any time. Only a live, acknowledged turn may
    /// answer tools/call. Never approve a native permission request.
    pub async fn respond(&mut self, value: &Value) -> Result<()> {
        let id = value["request_id"]
            .as_str()
            .context("Claude control request lacks an ID")?;
        let request = &value["request"];
        if request["subtype"] == "mcp_message" && request["server_name"] == "red" {
            let rpc = &request["message"];
            let result=match rpc["method"].as_str() {
                Some("initialize")=>json!({"protocolVersion":rpc["params"]["protocolVersion"],
                    "capabilities":{"tools":{}},"serverInfo":{"name":"red","version":env!("CARGO_PKG_VERSION")}}),
                Some("tools/list")=>json!({"tools":self.tools}),
                Some("tools/call")=>json!({"isError":true,"content":[{"type":"text","text":"No matching active Red tool call"}]}),
                Some("ping" | "notifications/initialized" | "notifications/cancelled")=>json!({}),
                _=>return self.write(json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":{
                    "mcp_response":{"jsonrpc":"2.0","id":rpc["id"],"error":{"code":-32601,"message":"Unknown method"}}
                }}})).await,
            };
            return self.mcp_reply(id, &rpc["id"], result).await;
        }
        let response = if request["subtype"] == "can_use_tool" {
            json!({"subtype":"success","request_id":id,"response":{"behavior":"deny","message":"Unsupported or inactive tool request"}})
        } else {
            json!({"subtype":"error","request_id":id,"error":"Unsupported Claude control request"})
        };
        self.write(json!({"type":"control_response","response":response}))
            .await
    }
    /// Used only before the first turn or when the conversation is idle.
    pub async fn request(&mut self, body: Value) -> Result<Value> {
        let id = uuid::Uuid::new_v4().to_string();
        self.control(&id, body).await?;
        loop {
            let mut frame = self.read().await?;
            if frame["type"] == "control_request" {
                self.respond(&frame).await?;
            }
            if frame["type"] == "control_response" && frame["response"]["request_id"] == id {
                let r = &mut frame["response"];
                ensure!(
                    r["subtype"] == "success",
                    "Claude Code refused the control request"
                );
                return Ok(r["response"].take());
            }
            if frame["type"] == "result" && frame["is_error"] == true {
                bail!("Claude Code could not open the conversation. Check your login and session.");
            }
        }
    }
    pub async fn initialize(&mut self) -> Result<Catalog> {
        let init = self
            .request(json!({"subtype":"initialize","sdkMcpServers":["red"]}))
            .await?;
        let info = self.model_info().await?;
        let models = init["models"]
            .as_array()
            .context("Claude Code did not provide a model catalog")?
            .iter()
            .filter_map(|v| model_option(v, &info))
            .collect();
        Ok(Catalog { info, models })
    }
    pub async fn model_info(&mut self) -> Result<ModelInfo> {
        let reply = self.request(json!({"subtype":"get_settings"})).await?;
        let model = reply["applied"]["model"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("Claude did not confirm its model")?;
        Ok(ModelInfo {
            model: label(model, 256),
            provider: Some("Claude Code".into()),
            effort: reply["applied"]["effort"].as_str().map(|e| label(e, 32)),
        })
    }
    pub fn validate(&self, frame: &Value, session: &str) -> Result<()> {
        ensure!(
            frame["session_id"] == session,
            "Claude Code returned a different session"
        );
        ensure!(
            frame["permissionMode"] != "bypassPermissions",
            "Claude Code reported permission bypass"
        );
        let caps = frame["capabilities"]
            .as_array()
            .context("Claude omitted its interrupt capabilities")?;
        ensure!(
            ["interrupt_receipt_v1", "interrupt_cancel_queued_v1"]
                .iter()
                .all(|cap| caps.iter().any(|x| x == *cap)),
            "Claude Code lacks the required interrupt capabilities"
        );
        let servers = frame["mcp_servers"]
            .as_array()
            .context("Claude did not report its MCP servers")?;
        let tools = frame["tools"]
            .as_array()
            .context("Claude did not report its tools")?;
        ensure!(
            servers.len() == 1
                && servers[0]["name"] == "red"
                && servers[0]["source"] == "sdk"
                && servers[0]["status"] == "connected"
                && tools.iter().any(|t| t != "Bash")
                && tools.iter().all(|t| (self.native && t == "Bash")
                    || self.names.iter().any(|name| t == name.as_str())),
            "Claude Code reported unexpected tools or a disconnected Red server"
        );
        Ok(())
    }
}

#[derive(Clone)]
pub(super) struct Catalog {
    pub info: ModelInfo,
    pub models: Vec<ModelOption>,
}

fn model_option(model: &Value, info: &ModelInfo) -> Option<ModelOption> {
    let value = model["value"].as_str()?;
    let name = model["resolvedModel"].as_str().unwrap_or(value);
    let efforts = model["supportedEffortLevels"].as_array().map(|levels| {
        levels
            .iter()
            .filter_map(|level| {
                Some(EffortOption {
                    reasoning_effort: level.as_str()?.into(),
                    description: None,
                    extra: Default::default(),
                })
            })
            .collect()
    });
    Some(ModelOption {
        model: if value == "default" { "default" } else { name }.into(),
        display_name: model["displayName"].as_str().map(|s| label(s, 128)),
        description: model["description"].as_str().map(|s| label(s, 512)),
        is_default: Some(value == "default"),
        default_reasoning_effort: info.effort.clone(),
        supported_reasoning_efforts: efforts,
        extra: Default::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bash_rules_are_scoped_and_interactive_mode_preserves_denials() {
        let dir = tempfile::tempdir().unwrap();
        let mut launch = Launch::new(None, false);
        launch.config_dir = Some(dir.path().into());
        let profile = json!({
            "enabledPlugins":{"untrusted":true}, "hooks":{"SessionStart":[]},
            "permissions":{"defaultMode":"bypassPermissions","allow":["Bash(mkdir:*)","Read","mcp__other"],
                "ask":["Bash(printf:*)","Write"],"deny":["Bash(rm:*)","Edit"]}
        });
        std::fs::write(dir.path().join("settings.json"), profile.to_string()).unwrap();
        for (mode, expected) in [
            (
                WorkspaceMode::Provider,
                json!({"allow":["Bash(mkdir:*)"],"ask":["Bash(printf:*)"],"deny":["Bash(rm:*)"]}),
            ),
            (
                WorkspaceMode::AskEveryTime,
                json!({"ask":["Bash"],"deny":["Bash(rm:*)"]}),
            ),
        ] {
            launch.mode = mode;
            let file = launch.settings(dir.path(), true).unwrap().unwrap();
            let settings: Value =
                serde_json::from_slice(&std::fs::read(file.path()).unwrap()).unwrap();
            assert_eq!(settings, json!({"permissions":expected}));
        }
        assert!(launch.settings(dir.path(), false).unwrap().is_none());
    }

    #[test]
    fn only_user_auth_and_model_settings_cross_the_process_boundary() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("workspace");
        let user = tmp.path().join("user");
        let project_dir = project.join(".claude");
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::create_dir_all(&user).unwrap();
        std::fs::write(
            project_dir.join("settings.json"),
            r#"{"apiKeyHelper":"never"}"#,
        )
        .unwrap();
        let mut launch = Launch::new(None, false);
        launch.config_dir = Some(project_dir);
        assert!(launch.settings(&project, false).is_err());
        let expected =
            json!({"env":{"ANTHROPIC_BASE_URL":"local"},"model":"sonnet","apiKeyHelper":"trusted"});
        let mut profile = expected.clone();
        profile["hooks"] = json!({"SessionStart":["never"]});
        profile["permissions"] = json!({"allow":["Bash"]});
        std::fs::write(user.join("settings.json"), profile.to_string()).unwrap();
        launch.config_dir = Some(user);
        let file = launch.settings(&project, false).unwrap().unwrap();
        let path = file.path().to_owned();
        assert_eq!(
            serde_json::from_slice::<Value>(&std::fs::read(&path).unwrap()).unwrap(),
            expected
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o077,
                0
            );
        }
        drop(file);
        assert!(!path.exists());
    }
}
