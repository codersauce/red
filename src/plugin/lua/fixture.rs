//! Controlled services used by the plugin authoring worker. Commands, views,
//! buffers, transactions, and input still run through the editor.
use super::super::{PluginRequest, RequestId};
use super::*;
use crate::plugin_contract::fixture::RunFixture;
use serde_json::{json, Value as Json};

#[derive(Default)]
pub(in crate::plugin::runtime) struct Services {
    processes: Vec<String>,
    active: BTreeMap<String, String>,
    next_process: usize,
    pub deferred: HashSet<String>,
    pending: BTreeMap<i64, String>,
    pub calls: Vec<String>,
    pub result: Option<Json>,
    now: u64,
    timers: BTreeMap<String, u64>,
    next_timer: u64,
}

impl Services {
    pub(super) fn guard(&mut self, kind: &str, action: &str, args: &MultiValue) -> Result<()> {
        ensure!(self.calls.len() < 4096, "fixture exceeded 4096 calls");
        self.calls.push(action.to_string());
        if kind == "listen" || kind == "latest" || kind == "helper" || kind == "result" {
            return Ok(());
        }
        if matches!(kind, "request" | "start") && self.deferred.contains(action) {
            return Ok(());
        }
        let allowed = matches!(
            action,
            "Print"
                | "PrintWarning"
                | "PublishIssue"
                | "ResolveIssue"
                | "Refresh"
                | "ClearSearchHighlight"
                | "OpenThemeBrowser"
                | "PreviewTheme"
                | "SetTheme"
                | "GetEditorInfo"
                | "GetEditorState"
                | "GetBufferText"
                | "GetSelection"
                | "GetViewportLayout"
                | "GetWindows"
                | "GetCursorPosition"
                | "GetCursorDisplayColumn"
                | "GetTextDisplayWidth"
                | "CharIndexToDisplayColumn"
                | "DisplayColumnToCharIndex"
                | "SetCursorPosition"
                | "OpenBufferById"
                | "OpenReadonlySplit"
                | "DocumentSnapshot"
                | "DocumentApply"
                | "DocumentUndo"
                | "EditHistory"
                | "GetStorage"
                | "SetStorage"
                | "GetConfig"
                | "OpenPicker"
                | "OpenConfirm"
                | "OpenInput"
                | "OpenComposer"
                | "ClosePicker"
                | "UpdatePickerItems"
                | "UpdatePickerQuery"
                | "UpdatePickerBusy"
                | "UpdatePickerBadges"
                | "UpdatePickerSelection"
                | "UpdatePickerStatus"
                | "SetDecorations"
                | "ClearDecorations"
                | "SetGutterSigns"
                | "ClearGutterSigns"
                | "CreateWindowBar"
                | "UpdateWindowBar"
                | "CloseWindowBar"
                | "CreateOverlay"
                | "UpdateOverlay"
                | "RemoveOverlay"
                | "UpdateOverlayBusy"
                | "OpenWorkspace"
                | "UpdateWorkspace"
                | "CloseWorkspace"
                | "CancelWorkspaceSearch"
                | "CreatePanel"
                | "UpdatePanel"
                | "ClosePanel"
                | "UpdateTreePanel"
                | "SetPanelStatus"
                | "CreateTextPanel"
                | "UpdateTextPanel"
                | "AppendTextPanel"
                | "SetTextPanelActions"
                | "SetTextPanelStatus"
                | "FocusPanel"
                | "FocusEditor"
                | "SetPanelVisible"
                | "SelectPanelRow"
                | "SpawnProcess"
                | "KillProcess"
                | "SetTimeout"
                | "CancelTimeout"
                | "MonotonicTime"
        );
        ensure!(allowed,"{action} requires a live service. For a request, list it in the fixture's defer array and supply a reply step");
        if matches!(action, "OpenPicker" | "UpdatePickerItems") {
            if let Some(Value::Table(items)) = args.get(1) {
                for item in items.sequence_values::<Table>() {
                    if let Value::Table(preview) = item?.raw_get("preview")? {
                        if let Some(path) = preview.raw_get::<Option<String>>("path")? {
                            let cwd = std::env::current_dir()?;
                            ensure!(
                                crate::utils::normalized_file_path(&path)?.starts_with(&cwd),
                                "preview is outside the fixture workspace"
                            );
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn execute(
        &mut self,
        action: &str,
        args: &[HostValue],
    ) -> Result<Option<HostValue>> {
        let result = match action {
            "SpawnProcess" => {
                let options: crate::plugin::process::ProcessSpawnOptions = serde_json::from_value(
                    HostValue::to_host_json(args.first().context("missing process options")?),
                )?;
                ensure!(
                    self.processes.contains(&options.command),
                    "add {:?} to the fixture processes list",
                    options.command
                );
                self.next_process += 1;
                let id = format!("mock-{}", self.next_process);
                self.active.insert(id.clone(), options.command);
                HostValue::String(id)
            }
            "KillProcess" => {
                if let Some(id) = args.first().and_then(HostValue::as_str) {
                    self.active.remove(id);
                }
                HostValue::Unit
            }
            "MonotonicTime" => HostValue::Int(self.now as i64),
            "SetTimeout" => {
                self.next_timer += 1;
                let id = format!("fixture-{}", self.next_timer);
                let ms = args
                    .first()
                    .and_then(super::super::value_to_u64)
                    .context("invalid timeout")?;
                self.timers.insert(id.clone(), self.now.saturating_add(ms));
                HostValue::String(id)
            }
            "CancelTimeout" => {
                if let Some(id) = args.first().and_then(HostValue::as_str) {
                    self.timers.remove(id);
                }
                HostValue::Unit
            }
            _ => return Ok(None),
        };
        Ok(Some(result))
    }

    pub(in crate::plugin::runtime) fn defer_request(&mut self, id: RequestId, name: &str) -> bool {
        if self.deferred.contains(name) {
            self.pending.insert(id.get(), name.to_owned());
            true
        } else {
            false
        }
    }
}

impl Runtime {
    pub(crate) fn start_fixture(&self, defer: &[String], processes: Vec<String>) -> Result<()> {
        let deferred = defer
            .iter()
            .map(|s| {
                HOST_API
                    .calls
                    .iter()
                    .find(|call| call.kind == "request" && (call.name == *s || call.lua == *s))
                    .map(|c| c.name.clone())
                    .with_context(|| format!("unknown request {s}"))
            })
            .collect::<Result<HashSet<_>>>()?;
        self.inner.lock().unwrap().host.fixture = Some(Services {
            processes,
            deferred,
            ..Services::default()
        });
        Ok(())
    }

    pub(crate) fn fixture_report(&self) -> Json {
        let inner = self.inner.lock().unwrap();
        let f = inner.host.fixture.as_ref().unwrap();
        json!({"calls":f.calls, "result":f.result,"finished":f.result.is_some(),"pending":f.pending,"timers":f.timers.len()})
    }

    pub(crate) async fn fixture_process_event(
        &mut self,
        program: &str,
        mut value: Json,
    ) -> Result<()> {
        let id = {
            let mut inner = self.inner.lock().unwrap();
            let services = inner.host.fixture.as_mut().unwrap();
            let id = services
                .active
                .iter()
                .find(|(_, p)| p.as_str() == program)
                .context("process is not active")?
                .0
                .clone();
            ensure!(
                matches!(
                    value["type"].as_str(),
                    Some("stdout" | "stderr" | "exit" | "error")
                ),
                "invalid process event"
            );
            if value["type"] == "exit" {
                services.active.remove(&id);
            }
            id
        };
        value["process_id"] = json!(id);
        self.notify(&format!("process:{id}"), value).await
    }

    pub(crate) fn reply_id(&self, request: &str, index: usize) -> Result<RequestId> {
        let mut inner = self.inner.lock().unwrap();
        let f = inner.host.fixture.as_mut().unwrap();
        let name = HOST_API
            .calls
            .iter()
            .find(|call| call.lua == request)
            .map_or(request, |call| call.name.as_str());
        ensure!(index >= 1, "reply index starts at 1");
        let id = *f
            .pending
            .iter()
            .filter(|(_, r)| *r == name)
            .nth(index - 1)
            .with_context(|| format!("no deferred {name} #{index}"))?
            .0;
        f.pending.remove(&id);
        Ok(RequestId::from_raw(id))
    }

    pub(crate) fn advance(&self, ms: u64) {
        let mut inner = self.inner.lock().unwrap();
        let f = inner.host.fixture.as_mut().unwrap();
        f.now = f.now.saturating_add(ms);
        let mut due = Vec::new();
        f.timers.retain(|id, when| {
            if *when <= f.now {
                due.push((*when, id.clone()));
                false
            } else {
                true
            }
        });
        due.sort();
        for (_, timer_id) in due {
            inner
                .host
                .send_request(PluginRequest::TimeoutCallback { timer_id });
        }
    }

    pub(crate) fn try_command(&self, cmd: &str, args: Json) -> Result<()> {
        let mut inner = self.inner.lock().unwrap();
        let RuntimeInner { plugins, host, .. } = &mut *inner;
        let registered = host
            .policy()
            .commands
            .get(cmd)
            .with_context(|| format!("unknown command {cmd}"))?;
        let HostHandler::Lua(h) = registered.callback.clone() else {
            bail!("expected Lua command")
        };
        let Some(Instance::Lua(p)) = plugins.get_mut(h.owner()) else {
            bail!("unknown owner")
        };
        let command = p.commands.iter().find(|c| c.name == cmd).unwrap();
        let args = if command.args.is_empty() && command.metadata.arguments {
            super::super::command_invocation_payload(
                cmd,
                args.as_str().context("expected raw command arguments")?,
            )
        } else {
            command.arguments(&args)?
        };
        p.invoke(&h, vec![HostValue::from_json(args)], host)?;
        Ok(())
    }
}

impl Plugin {
    pub(crate) async fn run_tests(
        &self,
        path: &str,
        source: &str,
        run_fixture: RunFixture,
    ) -> Result<Vec<String>> {
        let context: Table = self
            .lua
            .load(
                r#"
            local suspend=coroutine.yield
            return {run=function(_,fixture) return suspend(fixture) end}
        "#,
            )
            .eval()?;
        let mut passed = Vec::new();
        for (name, test) in &self.tests {
            let thread = self.lua.create_thread(test.clone())?;
            let mut arg = Value::Table(context.clone());
            for _ in 0..64 {
                self.instructions.store(0, Ordering::Relaxed);
                let res: Value = thread.resume(arg).with_context(|| format!("test {name}"))?;
                if thread.status() == ThreadStatus::Finished {
                    break;
                }
                let fixture =
                    serde_json::from_value(HostValue::to_host_json(&from_lua(&self.lua, res)?))?;
                let report = run_fixture(&self.name, path, source, fixture).await?;
                arg = self.lua.to_value(&report)?;
            }
            ensure!(
                thread.status() == ThreadStatus::Finished,
                "too many fixture runs in {name}"
            );
            passed.push(name.clone());
        }
        Ok(passed)
    }
}
