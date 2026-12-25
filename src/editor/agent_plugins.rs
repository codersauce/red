//! Agent access to the installed SDK and isolated plugin workers.
use super::{
    agent_disk_revision, normalized_file_path, resolve_agent_tool_path_kind, Editor, Runtime,
};
use crate::{
    agent_tools::{EditorToolCall, EditorToolRequest, PendingEditorTool},
    plugin::author::{self, Job},
    workspace_access::resolve_agent_file_or_directory,
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
};

type Work = Pin<Box<dyn Future<Output = Result<Value>> + Send>>;
const MAX_BYTES: usize = 4 * 1024 * 1024;
const MANIFEST: &str = "red-plugin.toml";

impl Editor {
    pub(super) fn dispatch_agent_plugin(&self, pending: PendingEditorTool, runtime: &Runtime) {
        let work = self.prepare_agent_plugin(&pending.request, runtime);
        let mut response = pending.response;
        tokio::spawn(async move {
            let result = match work {
                Err(e) => Err(e),
                Ok(work) => tokio::select! {
                    _=response.closed()=>return,
                    v=work=>v,
                },
            };
            let _ = response.send(result.map_err(|e| format!("{e:#}")));
        });
    }

    pub(super) fn prepare_agent_plugin(
        &self,
        request: &EditorToolRequest,
        runtime: &Runtime,
    ) -> Result<Work> {
        ensure!(
            self.agent_manager
                .is_session_active(request.session_id.as_str()),
            "inactive agent session"
        );
        let root = self
            .agent_manager
            .root()
            .context("missing agent root")?
            .to_owned();
        let sensitive = self.config.agent.allow_sensitive_paths;
        let grants = &self.config.agent.plugin_commands;
        match &request.call {
            EditorToolCall::PluginHelp { query } => {
                ensure!(query.len() <= 128, "query too long");
                let result = author::help(query);
                Ok(Box::pin(async move { Ok(result) }))
            }
            EditorToolCall::PluginCommand {
                owner: None,
                command: None,
                args: None,
            } => {
                let result = runtime.agent_commands(grants);
                ensure!(
                    result.to_string().len() <= 64 * 1024,
                    "command descriptions exceed limit"
                );
                Ok(Box::pin(async move { Ok(result) }))
            }
            EditorToolCall::PluginCommand {
                owner: Some(owner),
                command: Some(cmd),
                args,
            } => {
                let args = args.clone().unwrap_or_else(|| json!({}));
                ensure!(
                    args.is_object() && args.to_string().len() <= 64 * 1024,
                    "expected a bounded argument object"
                );
                let mut info = self.info();
                info.state.buffers.retain(|b| {
                    b.path.as_ref().is_none_or(|p| {
                        resolve_agent_tool_path_kind(&root, p, false, sensitive).is_ok()
                    })
                });
                info.state.buffers.truncate(500);
                let call = runtime.agent_invocation(
                    grants,
                    owner,
                    cmd,
                    args,
                    serde_json::to_value(info)?,
                )?;
                let handle = runtime.clone();
                let owner = owner.to_owned();
                Ok(Box::pin(async move {
                    let report = author::check_workspace(&root, Job::Agent { call }).await?;
                    ensure!(
                        handle.is_active_generation(
                            &owner,
                            report["generation"].as_u64().unwrap_or_default()
                        ),
                        "plugin changed during agent invocation"
                    );
                    Ok(report)
                }))
            }
            EditorToolCall::PluginCheck { path, tests } => {
                let resolved = resolve_agent_file_or_directory(&root, path, sensitive)?;
                ensure!(
                    resolved.is_dir() || is_source(&resolved),
                    "expected a Lua file or package directory"
                );
                let dir = if resolved.is_dir() {
                    resolved.as_path()
                } else {
                    resolved.parent().context("missing plugin root")?
                };
                let package = dir
                    .ancestors()
                    .take_while(|p| p.starts_with(&root))
                    .find(|p| p.join(MANIFEST).is_file());
                let path = if let Some(p) = package {
                    p.to_owned()
                } else {
                    resolved.clone()
                };
                let mut draft = Draft {
                    root,
                    source: path.clone(),
                    sensitive,
                    overlays: BTreeMap::new(),
                };
                let mut budget = MAX_BYTES;
                for b in self.buffer_manager.iter() {
                    let Some(file) = &b.file else { continue };
                    let f = normalized_file_path(file)?;
                    if !is_source(&f) || !draft.contains(&f) || draft.check(&f, false).is_err() {
                        continue;
                    }
                    let content = b.contents();
                    budget = budget
                        .checked_sub(content.len())
                        .context("draft exceeds 4 MiB")?;
                    draft.overlays.insert(f, (b.revision(), content));
                }
                let tests = *tests;
                Ok(Box::pin(async move {
                    let (dir, path, revisions) =
                        tokio::task::spawn_blocking(move || draft.copy()).await??;
                    let root = dir.path().display().to_string();
                    let report =
                        author::check_workspace(&path, if tests { Job::Test } else { Job::Check })
                            .await;
                    let report = match report {
                        Ok(report) => json!({"ok":true,"report":report,"revisions":revisions}),
                        Err(e) => {
                            json!({"ok":false,"diagnostic":e.to_string().replace(&root,"."),"revisions":revisions})
                        }
                    };
                    ensure!(
                        report.to_string().len() <= 64 * 1024,
                        "check report exceeds 64 KiB"
                    );
                    Ok(report)
                }))
            }
            _ => bail!("supply both owner and command, or omit all fields to list commands"),
        }
    }
}

struct Draft {
    root: PathBuf,
    source: PathBuf,
    sensitive: bool,
    overlays: BTreeMap<PathBuf, (u64, String)>,
}

fn is_source(file: &Path) -> bool {
    file.extension().is_some_and(|s| s == "lua") || file.file_name().is_some_and(|n| n == MANIFEST)
}

impl Draft {
    fn contains(&self, f: &Path) -> bool {
        f.starts_with(&self.source)
            || (!self.source.is_dir() && f.starts_with(self.source.with_extension("")))
    }

    fn check(&self, path: &Path, is_dir: bool) -> Result<PathBuf> {
        resolve_agent_tool_path_kind(
            &self.root,
            path.to_str().context("invalid source path")?,
            is_dir,
            self.sensitive,
        )
    }

    fn files(&self) -> Result<BTreeSet<PathBuf>> {
        let mut files: BTreeSet<_> = self.overlays.keys().cloned().collect();
        let mut paths = vec![self.source.clone()];
        if !self.source.is_dir() && self.source.with_extension("").is_dir() {
            paths.push(self.source.with_extension(""))
        }
        let mut scanned = 0;
        while let Some(path) = paths.pop() {
            let is_dir = path.is_dir();
            if self.check(&path, is_dir).is_err() {
                continue;
            }
            if is_dir {
                for item in fs::read_dir(path)? {
                    scanned += 1;
                    ensure!(
                        scanned <= 2048,
                        "too many plugin files: select a smaller source directory"
                    );
                    let path = item?.path();
                    if path
                        .file_name()
                        .is_some_and(|p| p.to_string_lossy().starts_with('.'))
                    {
                        continue;
                    }
                    if is_source(&path) || path.is_dir() {
                        paths.push(path)
                    }
                }
            } else if is_source(&path) {
                files.insert(path);
            }
        }
        ensure!(files.len() <= 256, "too many plugin sources");
        Ok(files)
    }

    fn copy(mut self) -> Result<(tempfile::TempDir, PathBuf, BTreeMap<String, u64>)> {
        let dir = tempfile::tempdir()?;
        let target = dir.path().join(self.source.strip_prefix(&self.root)?);
        let mut revisions = BTreeMap::new();
        let mut budget = MAX_BYTES;
        let cap = cap_std::fs::Dir::open_ambient_dir(&self.root, cap_std::ambient_authority())?;
        for f in self.files()? {
            self.check(&f, false)?;
            let rel = f.strip_prefix(&self.root)?;
            let (revision, content) = if let Some(overlay) = self.overlays.remove(&f) {
                overlay
            } else {
                let file = cap.open(rel)?;
                let metadata = file.metadata()?;
                ensure!(metadata.is_file(), "expected regular file");
                let contents =
                    crate::file_io::read_bounded_text(file, metadata.len(), budget as u64)?
                        .context("plugin draft exceeds 4 MiB")?;
                (agent_disk_revision(&contents), contents)
            };
            budget = budget
                .checked_sub(content.len())
                .context("plugin draft exceeds 4 MiB")?;
            revisions.insert(rel.to_string_lossy().into_owned(), revision);
            let file = dir.path().join(rel);
            fs::create_dir_all(file.parent().unwrap())?;
            fs::write(file, content)?;
        }
        Ok((dir, target, revisions))
    }
}
