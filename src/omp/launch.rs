//! oh-my-pi launch, version gate and newline-delimited RPC framing.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::timeout,
};

use crate::{agent_backend::types::ModelSelection, agent_tools::dispatch::tool_definitions, utils};

pub(crate) const MINIMUM_VERSION: &str = "19.8.16";
pub(super) const SETUP_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const FRAME_LIMIT: usize = 8 * 1024 * 1024;
const GUIDANCE: &str = "You are working in Red. Prefer Red's editor tools for reading and editing open buffers so the user can follow changes and undo them. Respect unsaved edits. Native tools see saved files on disk.";

pub(crate) fn supported(version: &str) -> bool {
    version
        .split(|c: char| c == '/' || c.is_whitespace())
        .find_map(|word| semver::Version::parse(word).ok())
        .is_some_and(|version| version >= semver::Version::parse(MINIMUM_VERSION).unwrap())
}

#[derive(Clone)]
pub(super) struct Launch {
    pub command: String,
    pub session_dir: Option<PathBuf>,
    pub allow_sensitive_paths: bool,
}

impl Launch {
    pub fn new(command: Option<&str>, allow_sensitive_paths: bool) -> Self {
        Self {
            command: command.unwrap_or("omp").into(),
            session_dir: std::env::var_os("OMP_SESSION_DIR")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| utils::home_dir().map(|home| home.join(".omp/agent/sessions"))),
            allow_sensitive_paths,
        }
    }

    pub async fn start(
        &self,
        cwd: &Path,
        conversation: Option<(&str, bool)>,
        model: Option<&ModelSelection>,
    ) -> Result<Process> {
        let executable = utils::find_executable(&self.command)
            .context("oh-my-pi was not found. Install it and run `omp` then `/login`.")?;
        let version = Command::new(&executable)
            .arg("--version")
            .kill_on_drop(true)
            .output()
            .await
            .context("Cannot check the oh-my-pi version")?;
        ensure!(
            version.status.success() && supported(&String::from_utf8_lossy(&version.stdout)),
            "Red requires oh-my-pi {MINIMUM_VERSION} or newer. Update oh-my-pi and retry."
        );
        let mut command = Command::new(executable);
        command
            .current_dir(cwd)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .args(["--mode", "rpc", "--cwd"])
            .arg(cwd);
        if let Some(dir) = &self.session_dir {
            command.arg("--session-dir").arg(dir);
        }
        match conversation {
            Some((id, true)) => {
                command.args(["--resume", id]);
            }
            Some((id, false)) => {
                command.args(["--session-id", id]);
            }
            None => {
                command.arg("--no-session");
            }
        }
        if conversation.is_some() {
            command.args(["--append-system-prompt", GUIDANCE]);
        }
        if let Some(model) = model {
            validate_model(model)?;
            if model.model != "default" {
                command.arg("--model").arg(&model.model);
            }
            if let Some(effort) = &model.effort {
                command.arg("--thinking").arg(effort);
            }
        }
        let mut child = command.spawn().context("Cannot start oh-my-pi")?;
        let mut process = Process {
            output: BufReader::new(child.stdout.take().unwrap()),
            input: child.stdin.take().unwrap(),
            partial: vec![],
            chunks: None,
            child,
        };
        let ready = timeout(SETUP_TIMEOUT, process.read())
            .await
            .context("oh-my-pi startup timed out")??;
        ensure!(
            ready["type"] == "ready",
            "oh-my-pi did not start its RPC session"
        );
        process
            .request(
                "protocol",
                json!({"type":"negotiate_protocol","protocolVersion":2}),
            )
            .await?;
        Ok(process)
    }
}

pub(super) fn validate_model(choice: &ModelSelection) -> Result<()> {
    ensure!(
        !choice.model.is_empty()
            && !choice.model.starts_with('-')
            && choice.model.len() <= 256
            && !choice.model.chars().any(char::is_control),
        "Invalid oh-my-pi model"
    );
    if let Some(effort) = &choice.effort {
        ensure!(
            matches!(
                effort.as_str(),
                "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "auto"
            ),
            "Unsupported oh-my-pi thinking level"
        );
    }
    Ok(())
}

pub(super) fn host_tools() -> Value {
    let tools = tool_definitions();
    let Some(items) = tools.as_array() else {
        return json!([]);
    };
    Value::Array(
        items
            .iter()
            .map(|tool| {
                json!({
                    "name": tool["name"],
                    "description": tool["description"],
                    "parameters": tool["inputSchema"],
                })
            })
            .collect(),
    )
}

pub(super) struct Process {
    pub child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    partial: Vec<u8>,
    chunks: Option<Chunks>,
}

struct Chunks {
    id: String,
    count: usize,
    bytes: usize,
    parts: Vec<Vec<u8>>,
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

impl Process {
    pub async fn write(&mut self, payload: Value) -> Result<()> {
        let mut data = serde_json::to_vec(&payload)?;
        ensure!(
            data.len() < FRAME_LIMIT,
            "oh-my-pi input exceeds the frame limit"
        );
        data.push(b'\n');
        timeout(SETUP_TIMEOUT, self.input.write_all(&data))
            .await
            .context("oh-my-pi input timed out")??;
        Ok(())
    }

    pub async fn read(&mut self) -> Result<Value> {
        loop {
            let remaining = FRAME_LIMIT - self.partial.len();
            let n = (&mut self.output)
                .take(remaining as u64)
                .read_until(b'\n', &mut self.partial)
                .await?;
            ensure!(
                n != 0,
                "oh-my-pi disconnected. Sign in with `omp` and `/login`."
            );
            ensure!(
                self.partial.last() == Some(&b'\n'),
                "Incomplete or oversized oh-my-pi frame"
            );
            let value: Value =
                serde_json::from_slice(&self.partial).context("Invalid oh-my-pi RPC frame")?;
            self.partial.clear();
            if value["type"] != "rpc_chunk" {
                return Ok(value);
            }
            if let Some(frame) = self.push_chunk(&value)? {
                return Ok(frame);
            }
        }
    }

    fn push_chunk(&mut self, value: &Value) -> Result<Option<Value>> {
        let id = value["chunkId"].as_str().context("Missing RPC chunk id")?;
        let index = value["index"].as_u64().context("Missing RPC chunk index")? as usize;
        let count = value["count"].as_u64().context("Missing RPC chunk count")? as usize;
        let bytes = value["byteLength"]
            .as_u64()
            .context("Missing RPC chunk size")? as usize;
        ensure!(
            count > 0 && count <= 4096 && bytes <= FRAME_LIMIT,
            "RPC chunk is too large"
        );
        let data = STANDARD
            .decode(value["data"].as_str().unwrap_or_default())
            .context("Invalid RPC chunk")?;
        let chunks = self.chunks.get_or_insert_with(|| Chunks {
            id: id.to_string(),
            count,
            bytes,
            parts: vec![Vec::new(); count],
        });
        ensure!(
            chunks.id == id
                && chunks.count == count
                && index < count
                && chunks.parts[index].is_empty(),
            "RPC chunk sequence broke"
        );
        chunks.parts[index] = data;
        if chunks.parts.iter().any(Vec::is_empty) {
            return Ok(None);
        }
        let mut joined = Vec::with_capacity(chunks.bytes);
        for part in &chunks.parts {
            joined.extend_from_slice(part);
        }
        let expected = chunks.bytes;
        self.chunks = None;
        ensure!(joined.len() == expected, "RPC chunk length mismatch");
        Ok(Some(serde_json::from_slice(&joined)?))
    }

    pub async fn request(&mut self, id: &str, mut payload: Value) -> Result<Value> {
        payload["id"] = json!(id);
        self.write(payload).await?;
        loop {
            let frame = self.read().await?;
            if frame["type"] == "response" && frame["id"] == id {
                ensure!(
                    frame["success"] == true,
                    "{}",
                    frame["error"].as_str().unwrap_or("oh-my-pi request failed")
                );
                return Ok(frame);
            }
        }
    }

    pub async fn install_tools(&mut self) -> Result<()> {
        self.request(
            "tools",
            json!({"type":"set_host_tools","tools": host_tools()}),
        )
        .await?;
        Ok(())
    }
}

pub(super) fn split_model(model: &str) -> Result<(&str, &str)> {
    model
        .split_once('/')
        .filter(|(provider, id)| !provider.is_empty() && !id.is_empty())
        .context("oh-my-pi models are named provider/id")
}

pub(super) async fn catalog(
    process: &mut Process,
) -> Result<(
    crate::agent_backend::types::ModelInfo,
    Vec<crate::agent_backend::types::ModelOption>,
)> {
    use crate::agent_backend::types::{EffortOption, ModelInfo, ModelOption};
    let state = process
        .request("state", json!({"type":"get_state"}))
        .await?;
    let models = process
        .request("models", json!({"type":"get_available_models"}))
        .await?;
    let levels = process
        .request("thinking", json!({"type":"get_available_thinking_levels"}))
        .await
        .ok();
    let efforts = levels
        .as_ref()
        .and_then(|frame| frame["data"]["levels"].as_array())
        .map(|levels| {
            levels
                .iter()
                .filter_map(|level| level.as_str())
                .map(|level| EffortOption {
                    reasoning_effort: level.into(),
                    description: None,
                    extra: Default::default(),
                })
                .collect::<Vec<_>>()
        });
    let current = &state["data"]["model"];
    let id = current["id"].as_str().unwrap_or("default");
    let provider = current["provider"].as_str().unwrap_or_default();
    // The picker keys models as provider/id. A bare id would not match the list.
    let model = if provider.is_empty() || id.contains('/') {
        id.to_string()
    } else {
        format!("{provider}/{id}")
    };
    let info = ModelInfo {
        model,
        provider: current["provider"].as_str().map(str::to_string),
        effort: state["data"]["thinkingLevel"].as_str().map(str::to_string),
    };
    let mut catalog = Vec::new();
    for model in models["data"]["models"].as_array().into_iter().flatten() {
        let id = model["id"].as_str().unwrap_or_default();
        let provider = model["provider"].as_str().unwrap_or_default();
        if id.is_empty() || provider.is_empty() {
            continue;
        }
        catalog.push(ModelOption {
            model: format!("{provider}/{id}"),
            display_name: model["name"].as_str().map(str::to_string),
            description: model["description"]
                .as_str()
                .map(|text| crate::agent_tools::presentation::label(text, 240)),
            is_default: Some(format!("{provider}/{id}") == info.model),
            default_reasoning_effort: info.effort.clone(),
            supported_reasoning_efforts: efforts.clone(),
            extra: Default::default(),
        });
        if catalog.len() == 500 {
            break;
        }
    }
    if catalog.is_empty() {
        bail!("oh-my-pi reported no models. Sign in with `omp` and `/login`.");
    }
    Ok((info, catalog))
}

#[cfg(test)]
mod tests {
    use super::supported;

    #[test]
    fn version_gate_accepts_the_tested_release_and_rejects_older_or_junk() {
        assert!(supported("omp/19.8.16"));
        assert!(supported("omp/19.9.0"));
        assert!(!supported("omp/19.8.15"));
        assert!(!supported("oh-my-pi"));
    }
}
