//! Lazy, supervised native companion processes for trusted external plugins.
//!
//! A companion is started only after its owning plugin issues its first RPC
//! request. Messages are newline-delimited JSON with bounded frame sizes. Red supplies
//! monotonically increasing request IDs, enforces timeouts, validates response
//! ownership, and tears children down with the editor.

use std::{
    collections::HashMap,
    future::Future,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::{
    io::{AsyncReadExt as _, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::{watch, Mutex},
    time::timeout,
};

use super::package::{PluginId, PluginPackageManager};

const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
const MAX_DIAGNOSTIC_BYTES: usize = 16 * 1024;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// One successful companion response and any progress frames received before it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CompanionCallResult {
    pub result: Value,
    pub progress: Vec<Value>,
}

#[derive(Debug, Serialize)]
struct CompanionRequest<'a> {
    id: u64,
    method: &'a str,
    params: &'a Value,
}

#[derive(Debug, Deserialize)]
struct CompanionResponse {
    id: u64,
    #[serde(default)]
    result: Value,
    error: Option<CompanionResponseError>,
    progress: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct CompanionResponseError {
    code: Option<String>,
    message: String,
}

struct CompanionProcess {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    diagnostics: Arc<Mutex<Vec<u8>>>,
    next_request_id: u64,
}

/// One plugin's companion. A call keeps `process` locked until it is answered.
struct Companion {
    process: Mutex<Option<CompanionProcess>>,
    stopped: watch::Sender<bool>,
}

impl Companion {
    /// Waits until a stopped call has let go of the process, then ends it.
    async fn close(&self) {
        if let Some(process) = self.process.lock().await.take() {
            let _ = process.stop().await;
        }
    }
}

/// Owns lazily spawned companion children for one editor instance.
pub struct CompanionManager {
    packages: PluginPackageManager,
    companions: std::sync::Mutex<HashMap<PluginId, Arc<Companion>>>,
}

impl CompanionManager {
    /// Creates an idle manager. Construction performs no process or network work.
    #[must_use]
    pub fn new(config_dir: impl Into<PathBuf>) -> Self {
        Self {
            packages: PluginPackageManager::new(config_dir),
            companions: std::sync::Mutex::default(),
        }
    }

    fn companions(&self) -> std::sync::MutexGuard<'_, HashMap<PluginId, Arc<Companion>>> {
        self.companions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn companion(&self, owner: &PluginId) -> Arc<Companion> {
        Arc::clone(self.companions().entry(owner.clone()).or_insert_with(|| {
            Arc::new(Companion {
                process: Mutex::new(None),
                stopped: watch::Sender::new(false),
            })
        }))
    }

    /// Ends every call of one plugin. Later calls start a new companion.
    fn retire(&self, owner: &PluginId) -> Option<Arc<Companion>> {
        let companion = self.companions().remove(owner)?;
        companion.stopped.send_replace(true);
        Some(companion)
    }

    /// Calls one companion method and waits for its matching bounded response.
    ///
    /// The call belongs to the plugin's companion as soon as this returns, so a
    /// [`Self::stop`] that follows also ends a call nobody has polled yet.
    pub fn call(
        self: &Arc<Self>,
        owner: &str,
        method: String,
        params: Value,
        timeout_duration: Option<Duration>,
    ) -> impl Future<Output = Result<CompanionCallResult>> + Send + 'static {
        let owner = PluginId::parse(owner);
        let companion = match &owner {
            Ok(owner) if method == "$cancel" => self.retire(owner),
            Ok(owner) => Some(self.companion(owner)),
            Err(_) => None,
        };
        let manager = Arc::clone(self);
        async move {
            let owner = owner?;
            anyhow::ensure!(!method.trim().is_empty(), "companion method is empty");
            if method == "$cancel" {
                if let Some(companion) = companion {
                    companion.close().await;
                }
                return Ok(CompanionCallResult {
                    result: serde_json::json!({ "cancelled": true }),
                    progress: Vec::new(),
                });
            }
            let companion = companion.context("companion is not available")?;
            let mut stopped = companion.stopped.subscribe();
            tokio::select! {
                biased;
                _ = stopped.wait_for(|stopped| *stopped) => {
                    anyhow::bail!("the companion of `{owner}` was stopped")
                }
                result = manager.exchange(&companion, &owner, &method, &params, timeout_duration) => result,
            }
        }
    }

    async fn exchange(
        &self,
        companion: &Companion,
        owner: &PluginId,
        method: &str,
        params: &Value,
        timeout_duration: Option<Duration>,
    ) -> Result<CompanionCallResult> {
        let mut current = companion.process.lock().await;
        if let Some(process) = current.as_mut() {
            if process.child.try_wait()?.is_some() {
                *current = None;
            }
        }
        let request_id = current.as_ref().map_or(1, |p| p.next_request_id);
        let frame = crate::framing::json_line(&CompanionRequest {
            id: request_id,
            method,
            params,
        })?;
        anyhow::ensure!(
            frame.len() <= MAX_FRAME_BYTES + 1,
            "companion request exceeds {MAX_FRAME_BYTES} bytes"
        );
        // The request owns its stream until it receives a terminal response.
        // Cancellation drops the child (kill_on_drop), so a later request
        // cannot consume an earlier request's progress or terminal frame.
        let mut process = match current.take() {
            Some(process) => process,
            None => self.spawn(owner).await?,
        };
        process.next_request_id = request_id.saturating_add(1);
        let duration = timeout_duration.unwrap_or(DEFAULT_TIMEOUT).min(MAX_TIMEOUT);
        let terminal = timeout(duration, async {
            crate::framing::write_frame(&mut process.stdin, &frame).await?;
            read_response(&mut process, request_id).await
        })
        .await;
        let response = match terminal {
            Ok(Ok(response)) => response,
            Ok(Err(error)) => {
                let _ = process.stop().await;
                return Err(error);
            }
            Err(_) => {
                process.stop().await?;
                anyhow::bail!(
                    "companion request `{method}` timed out after {} ms",
                    duration.as_millis()
                )
            }
        };
        if response.reusable {
            *current = Some(process);
        }
        response.result
    }

    /// Stops the companion of a plugin that was unloaded or replaced.
    pub fn stop(&self, owner: &str) {
        let companion = PluginId::parse(owner)
            .ok()
            .and_then(|owner| self.retire(&owner));
        if let Some(companion) = companion {
            tokio::spawn(async move { companion.close().await });
        }
    }

    /// Stops all children owned by this editor instance.
    pub async fn shutdown(&self) {
        let owners = self.companions().keys().cloned().collect::<Vec<_>>();
        let companions = owners.iter().filter_map(|owner| self.retire(owner));
        futures::future::join_all(companions.map(|companion| async move {
            companion.close().await;
        }))
        .await;
    }

    async fn spawn(&self, owner: &PluginId) -> Result<CompanionProcess> {
        let (installed, manifest) = self.packages.require_package(owner)?;
        anyhow::ensure!(installed.enabled, "plugin `{owner}` is disabled");
        let command = manifest
            .companion_command(&installed.package_root)
            .ok_or_else(|| {
                anyhow::anyhow!("plugin `{owner}` has no companion for this platform")
            })?;
        ensure_executable_in_package(&command, &installed.package_root)?;
        let data_dir = self.packages.data_dir(owner);
        tokio::fs::create_dir_all(&data_dir)
            .await
            .with_context(|| format!("failed to create {}", data_dir.display()))?;

        let mut program = Command::new(&command);
        program
            .current_dir(&installed.package_root)
            .env("RED_PLUGIN_ID", owner.as_str())
            .env("RED_PLUGIN_PROTOCOL", "1")
            .env("RED_PLUGIN_DATA_DIR", data_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // The plugin may just have been installed.
        let child = crate::utils::spawn_written_program(&mut program)
            .await
            .with_context(|| {
                format!(
                    "failed to start companion for `{owner}` from {}",
                    command.display()
                )
            })?;
        CompanionProcess::new(child)
    }
}

impl CompanionProcess {
    fn new(mut child: Child) -> Result<Self> {
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("companion stdin was not captured"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow::anyhow!("companion stdout was not captured"))?;
        let mut stderr = child
            .stderr
            .take()
            .ok_or_else(|| anyhow::anyhow!("companion stderr was not captured"))?;
        let diagnostics = Arc::new(Mutex::new(Vec::new()));
        let diagnostic_sink = Arc::clone(&diagnostics);
        tokio::spawn(async move {
            let mut chunk = [0_u8; 1024];
            while let Ok(read) = stderr.read(&mut chunk).await {
                if read == 0 {
                    break;
                }
                let mut retained = diagnostic_sink.lock().await;
                retained.extend_from_slice(&chunk[..read]);
                if retained.len() > MAX_DIAGNOSTIC_BYTES {
                    let overflow = retained.len() - MAX_DIAGNOSTIC_BYTES;
                    retained.drain(..overflow);
                }
            }
        });
        Ok(CompanionProcess {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            diagnostics,
            next_request_id: 1,
        })
    }

    async fn stop(mut self) -> Result<()> {
        if self.child.try_wait()?.is_none() {
            self.child.start_kill()?;
            let _ = timeout(Duration::from_secs(2), self.child.wait()).await;
        }
        Ok(())
    }
}

struct TerminalResponse {
    result: Result<CompanionCallResult>,
    reusable: bool,
}

async fn read_response(
    process: &mut CompanionProcess,
    request_id: u64,
) -> Result<TerminalResponse> {
    let mut progress = Vec::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        let end = crate::framing::read_line(&mut process.stdout, &mut line, MAX_FRAME_BYTES)
            .await
            .context("failed to read companion response")?;
        if end == crate::framing::LineEnd::Limit {
            anyhow::bail!("companion response exceeds {MAX_FRAME_BYTES} bytes");
        }
        if line.is_empty() {
            let diagnostics = process.diagnostics.lock().await;
            let message = String::from_utf8_lossy(&diagnostics).trim().to_string();
            if message.is_empty() {
                anyhow::bail!("companion exited before responding");
            }
            anyhow::bail!("companion exited before responding: {message}");
        }
        let response: CompanionResponse =
            serde_json::from_slice(&line).context("companion returned invalid JSON")?;
        anyhow::ensure!(
            response.id == request_id,
            "companion response id {} does not match request {request_id}",
            response.id
        );
        if let Some(value) = response.progress {
            progress.push(value);
            continue;
        }
        let result = match response.error {
            Some(error) => {
                let code = error.code.as_deref().unwrap_or("companion_error");
                Err(anyhow::anyhow!("{code}: {}", error.message))
            }
            None => Ok(CompanionCallResult {
                result: response.result,
                progress,
            }),
        };
        return Ok(TerminalResponse {
            result,
            reusable: end == crate::framing::LineEnd::Newline,
        });
    }
}

fn ensure_executable_in_package(command: &Path, package_root: &Path) -> Result<()> {
    let command = command
        .canonicalize()
        .with_context(|| format!("failed to resolve companion {}", command.display()))?;
    let root = package_root
        .canonicalize()
        .with_context(|| format!("failed to resolve package {}", package_root.display()))?;
    anyhow::ensure!(
        command.starts_with(&root),
        "companion executable escapes its plugin package"
    );
    anyhow::ensure!(command.is_file(), "companion executable is not a file");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn process(script: &str) -> CompanionProcess {
        let child = Command::new("sh")
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        CompanionProcess::new(child).unwrap()
    }

    #[cfg(unix)]
    async fn insert(manager: &CompanionManager, owner: &PluginId, process: CompanionProcess) {
        *manager.companion(owner).process.lock().await = Some(process);
    }

    #[cfg(unix)]
    async fn is_running(manager: &CompanionManager, owner: &PluginId) -> bool {
        manager.companion(owner).process.lock().await.is_some()
    }

    #[cfg(unix)]
    async fn wait_until_gone(pid: i32) {
        timeout(Duration::from_secs(5), async {
            while nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the companion must not outlive its plugin");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_companion_that_hangs_can_be_stopped_during_a_call() {
        let dir = tempfile::tempdir().unwrap();
        for how in ["shutdown", "stop", "$cancel"] {
            let manager = Arc::new(CompanionManager::new(dir.path()));
            let hanging = PluginId::parse("hanging").unwrap();
            let other = PluginId::parse("other").unwrap();
            let companion = process("exec sleep 60");
            let pid = i32::try_from(companion.child.id().unwrap()).unwrap();
            insert(&manager, &hanging, companion).await;
            let answer = r#"read request; echo '{"id":1,"result":1}'; read next"#;
            insert(&manager, &other, process(answer)).await;

            let call = tokio::spawn(manager.call("hanging", "wait".into(), Value::Null, None));
            tokio::time::sleep(Duration::from_millis(20)).await;
            timeout(Duration::from_secs(10), async {
                // Companions of other plugins don't have to wait for it.
                manager
                    .call("other", "answer".into(), Value::Null, None)
                    .await
                    .unwrap();
                match how {
                    "shutdown" => manager.shutdown().await,
                    "stop" => manager.stop("hanging"),
                    _ => {
                        manager
                            .call("hanging", how.into(), Value::Null, None)
                            .await
                            .unwrap();
                    }
                }
                let error = call.await.unwrap().unwrap_err();
                assert!(error.to_string().contains("was stopped"), "{error}");
            })
            .await
            .unwrap_or_else(|_| panic!("{how} must not wait for the companion"));
            wait_until_gone(pid).await;
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stopping_a_companion_ends_a_call_that_has_not_started() {
        let dir = tempfile::tempdir().unwrap();
        let manager = Arc::new(CompanionManager::new(dir.path()));
        let call = manager.call("test", "late".into(), Value::Null, None);
        manager.stop("test");
        let error = call.await.unwrap_err();
        assert!(error.to_string().contains("was stopped"), "{error}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_terminal_responses_allow_companion_reuse() {
        let dir = tempfile::tempdir().unwrap();
        let manager = Arc::new(CompanionManager::new(dir.path()));
        let owner = PluginId::parse("test").unwrap();
        let script = format!(
            r#"read -r request
            echo '{{"id":1,"error":{{"message":"unavailable"}}}}'
            read -r request
            echo '{{"id":2,"progress":1}}'
            echo '{{"id":2,"result":2}}'
            read -r request
            printf '{{"id":3,"progress":"%{MAX_FRAME_BYTES}s"}}\n' x
            echo '{{"id":3,"result":3}}'
        "#
        );
        insert(&manager, &owner, process(&script)).await;
        let err = manager
            .call("test", "first".to_string(), Value::Null, None)
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "companion_error: unavailable");
        let result = manager
            .call("test", "second".to_string(), Value::Null, None)
            .await
            .unwrap();
        assert_eq!(result.progress, vec![Value::from(1)]);
        assert_eq!(result.result, 2);
        let err = manager
            .call("test", "third".to_string(), Value::Null, None)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("exceeds"), "{err}");
        assert!(!is_running(&manager, &owner).await);

        insert(
            &manager,
            &owner,
            process(r#"read request; printf '{"id":1,"result":4}'"#),
        )
        .await;
        let final_reply = manager
            .call("test", "last".to_string(), Value::Null, None)
            .await
            .unwrap();
        assert_eq!(final_reply.result, 4);
        assert!(!is_running(&manager, &owner).await);

        insert(&manager, &owner, process("read request; read next")).await;
        let call = manager.call("test", "cancel".to_string(), Value::Null, None);
        assert!(timeout(Duration::from_millis(20), call).await.is_err());
        assert!(!is_running(&manager, &owner).await);
    }

    #[test]
    fn companion_paths_cannot_escape_the_package() {
        let package = tempfile::tempdir().unwrap();
        let outside = tempfile::NamedTempFile::new().unwrap();
        assert!(ensure_executable_in_package(outside.path(), package.path()).is_err());
    }

    #[test]
    fn manager_construction_never_starts_or_scans_a_companion() {
        let config = tempfile::tempdir().unwrap();
        let manager = CompanionManager::new(config.path());

        assert!(manager.companions().is_empty());
        assert!(!config.path().join("plugin-data").exists());
    }
}
