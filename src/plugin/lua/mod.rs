//! Lua 5.5 instances. Red resumes a handler only on the editor thread. Each
//! yielded operation is translated by the same host used by the Husk adapter.
mod agent;
pub(crate) use crate::assets::lua_catalog as catalog;
mod command;
pub(crate) use agent::Invocation;
mod fixture;
use command::Command;
pub(super) use fixture::Services;
mod check;
mod pattern;
mod resources;
pub(super) use resources::{event_handlers, Owners};
mod source;
use crate::plugin::source::PluginInputs;
use source::Inputs;
mod value;

pub(crate) use source::{is_entry, module_root, read_entry};
use value::{from_lua, to_lua};

use anyhow::{bail, ensure, Context, Result};
use mlua::{
    chunk::ChunkMode, thread::ThreadStatus, Function, HookTriggers, Lua, LuaOptions, LuaSerdeExt,
    MultiValue, StdLib, Table, Thread, Value, VmState,
};
use std::{
    collections::{BTreeMap, HashSet},
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc,
    },
};

use super::{
    CommandMetadata, ComposerHandlers, DialogHandlers, Handler as HostHandler, Instance,
    PickerHandlers, RedCommand, RedHost, Runtime, RuntimeInner, Value as HostValue,
};
use crate::plugin::api::HOST_API;

const HEAP_LIMIT: usize = 64 * 1024 * 1024;
// VM bytecode instructions are smaller than Husk's metered operations.
const TURN_LIMIT: usize = 2_000_000;
const HOOK_INTERVAL: u32 = 500;
const MAX_REGISTRATIONS: usize = 2048;

pub(crate) struct Plugin {
    lifetime: Arc<()>,
    name: String,
    generation: u64,
    lua: Lua,
    red: Table,
    env: Table,
    instructions: Arc<AtomicUsize>,
    commands: Vec<Command>,
    events: Vec<(String, Function)>,
    config: Vec<(String, Function)>,
    hooks: BTreeMap<String, Function>,
    readonly: bool,
    entry_source: String,
    sources: Inputs,
    tests: Vec<(String, Function)>,
    latest: BTreeMap<String, u64>,
    next_task: u64,
}

#[derive(Clone, Debug)]
enum Target {
    Function {
        function: Function,
        context: bool,
    },
    Task {
        thread: Thread,
        cancel: bool,
        key: Option<(String, u64)>,
    },
}

#[derive(Clone, Debug)]
pub(super) struct Handler {
    dynamic: bool,
    owner: String,
    generation: u64,
    target: Target,
}

impl Handler {
    pub(super) fn owner(&self) -> &str {
        &self.owner
    }
    pub(super) fn is_task(&self) -> bool {
        matches!(self.target, Target::Task { .. })
    }
}

fn callbacks(declarations: &Table, group: &str) -> Result<Vec<(String, Function)>> {
    let list = declarations.get::<Table>(group)?;
    ensure!(
        list.raw_len() <= MAX_REGISTRATIONS,
        "too many {group} declarations"
    );
    list.sequence_values::<Table>()
        .map(|desc| {
            let desc = desc?;
            Ok((desc.get("name")?, desc.get("run")?))
        })
        .collect()
}

fn limited_state(heap_limit: usize, turn_limit: usize) -> Result<(Lua, Arc<AtomicUsize>)> {
    let lua = Lua::new_with(
        StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::UTF8 | StdLib::COROUTINE,
        LuaOptions::default(),
    )?;
    lua.set_memory_limit(heap_limit)?;
    let instructions = Arc::new(AtomicUsize::new(0));
    let budget = pattern::Budget {
        used: instructions.clone(),
        limit: turn_limit,
    };
    pattern::install(&lua, budget.clone(), heap_limit)?;
    lua.set_global_hook(
        HookTriggers::new().every_nth_instruction(HOOK_INTERVAL),
        move |_, _| {
            budget.charge(HOOK_INTERVAL as usize)?;
            Ok(VmState::Continue)
        },
    )?;
    Ok((lua, instructions))
}

fn base_environment(lua: &Lua) -> Result<Table> {
    let env = lua.create_table()?;
    for key in [
        "assert", "error", "ipairs", "pairs", "next", "select", "tonumber", "tostring", "type",
        "rawequal", "rawget", "math", "table", "string", "utf8", "_VERSION",
    ] {
        env.set(key, lua.globals().get::<Value>(key)?)?;
    }
    Ok(env)
}

/// Filetype rules have no editor handle, module loader or host calls.
/// Compile on load to reject invalid rules before replacing the registry.
/// Each invocation runs in a fresh bounded state off the editor thread.
pub(crate) fn compile_filetype_callback(source: &str) -> Result<red_filetype::Callback, String> {
    fn compile(source: &str) -> Result<(Lua, Table, Function)> {
        let (lua, _) = limited_state(1024 * 1024, 50_000)?;
        let env = base_environment(&lua)?;
        let function = lua
            .load(source)
            .set_name("filetypes.rules.callback")
            .set_mode(ChunkMode::Text)
            .set_environment(env.clone())
            .into_function()?;
        Ok((lua, env, function))
    }
    if source.len() > 16 * 1024 {
        return Err("filetype callback exceeds 16 KiB".to_owned());
    }
    compile(source).map_err(|e| e.to_string())?;
    let source = source.to_owned();
    Ok(Arc::new(move |input| {
        let (lua, env, function) = compile(&source).ok()?;
        env.set("path", input.path).ok()?;
        env.set("contents", input.prefix).ok()?;
        env.set("captures", lua.create_sequence_from(input.captures).ok()?)
            .ok()?;
        match function.call::<Value>(()).ok()? {
            Value::Boolean(true) => Some(input.filetype.to_owned()),
            Value::String(id) => Some(id.to_str().ok()?.to_string()),
            _ => None,
        }
    }))
}

impl Plugin {
    fn discard_sources(&self) {
        self.sources.sources.lock().unwrap().clear();
        if self.entry_source.is_empty() {
            self.sources.modules.lock().unwrap().clear();
        }
    }

    pub(crate) fn prepare(name: &str, path: &str, src: &str) -> Result<Self> {
        Self::prepare_with(name, path, path, src, Inputs::default())
    }

    pub(crate) fn prepare_test(name: &str, path: &str, file: &str, src: &str) -> Result<Self> {
        Self::prepare_with(name, path, file, src, Inputs::default())
    }

    fn prepare_with(name: &str, path: &str, file: &str, src: &str, inputs: Inputs) -> Result<Self> {
        inputs.record(file, src)?;
        ensure!(src.len() <= source::MAX_SOURCE, "Lua source exceeds 4 MiB");
        let (lua, instructions) = limited_state(HEAP_LIMIT, TURN_LIMIT)?;
        let (red, declarations, bind, finish, seal): (Table, Table, Function, Function, Function) =
            lua.load(include_str!("sdk.lua"))
                .set_name("@red/sdk.lua")
                .eval()?;
        for call in &HOST_API.calls {
            bind.call::<()>((call.lua.as_str(), call.kind.as_str(), call.name.as_str()))?;
        }
        for helper in &HOST_API.lua_helpers {
            if let Some(native) = &helper.native {
                bind.call::<()>((helper.name.as_str(), "helper", native.as_str()))?;
            }
        }

        red.set(
            "array",
            lua.create_function(|lua, t: Option<Table>| {
                let t = match t {
                    Some(t) => t,
                    None => lua.create_table()?,
                };
                t.set_metatable(Some(lua.array_metatable()))?;
                Ok(t)
            })?,
        )?;
        let json = lua.create_table()?;
        json.set("null", lua.null())?;
        json.set(
            "decode",
            lua.create_function(|lua, s: String| {
                let value: serde_json::Value =
                    serde_json::from_str(&s).map_err(mlua::Error::external)?;
                lua.to_value(&value)
            })?,
        )?;
        json.set(
            "encode",
            lua.create_function(|lua, value: Value| {
                let v = from_lua(lua, value).map_err(mlua::Error::external)?;
                Ok(HostValue::to_host_json(&v).to_string())
            })?,
        )?;
        red.set("json", json)?;
        red.set("state", lua.create_table()?)?;
        red.set("host_version", HOST_API.version.as_str())?;
        let util: Table = lua
            .load(include_str!("values.lua"))
            .set_name("@red/values.lua")
            .call(red.clone())?;
        red.set("util", util)?;
        finish.call::<()>(())?;
        let env = base_environment(&lua)?;
        let gate = source::install_require(&lua, &env, &red, path, inputs.clone())?;
        lua.load(src)
            .set_name(format!("@{file}"))
            .set_mode(ChunkMode::Text)
            .set_environment(env.clone())
            .exec()
            .map_err(|e| anyhow::anyhow!("{path}: {e}"))?;
        gate.set("closed", true)?;
        seal.call::<()>(())?;
        let mut commands = Vec::new();
        let mut names = HashSet::new();
        for spec in declarations
            .get::<Table>("commands")?
            .sequence_values::<Table>()
        {
            let cmd = Command::read(&lua, spec?)?;
            ensure!(
                names.insert(cmd.name.clone()),
                "duplicate command {}",
                cmd.name
            );
            ensure!(commands.len() < MAX_REGISTRATIONS, "too many commands");
            commands.push(cmd);
        }
        let mut hooks = BTreeMap::new();
        for (name, f) in callbacks(&declarations, "lifecycle")? {
            ensure!(
                matches!(
                    name.as_str(),
                    "activate" | "deactivate" | "state_export" | "state_import" | "before_exit"
                ),
                "unknown lifecycle hook {name}"
            );
            ensure!(
                hooks.insert(name.clone(), f).is_none(),
                "duplicate lifecycle hook {name}"
            );
        }
        Ok(Self {
            lifetime: Arc::new(()),
            name: name.to_string(),
            generation: LUA_GENERATIONS.fetch_add(1, Ordering::Relaxed),
            events: callbacks(&declarations, "events")?,
            config: callbacks(&declarations, "config")?,
            tests: callbacks(&declarations, "tests")?,
            hooks,
            sources: inputs,
            readonly: false,
            entry_source: if commands.iter().any(|c| c.agent) {
                src.into()
            } else {
                String::new()
            },
            lua,
            red,
            env,
            commands,
            instructions,
            latest: BTreeMap::new(),
            next_task: 0,
        })
    }

    pub(super) fn available_heap_bytes(&self) -> usize {
        HEAP_LIMIT.saturating_sub(self.lua.used_memory())
    }

    fn handler(&self, target: Target) -> HostHandler {
        HostHandler::Lua(Handler {
            dynamic: false,
            owner: self.name.clone(),
            generation: self.generation,
            target,
        })
    }

    fn function(&self, function: &Function, context: bool) -> HostHandler {
        self.handler(Target::Function {
            function: function.clone(),
            context,
        })
    }

    fn listen(
        &self,
        host: &mut RedHost,
        event: String,
        func: &Function,
        dynamic: bool,
    ) -> Result<()> {
        ensure!(!event.is_empty() && event.len() < 256, "invalid event name");
        let listeners = &mut host.policy_mut().event_listeners;
        ensure!(
            listeners.len() < MAX_REGISTRATIONS,
            "too many event subscriptions"
        );
        let vec = listeners.entry(event).or_default();
        ensure!(vec.len() < MAX_REGISTRATIONS, "too many event listeners");
        let mut handler = self.function(func, true);
        if let HostHandler::Lua(h) = &mut handler {
            h.dynamic = dynamic;
        }
        Arc::make_mut(vec).push(handler);
        Ok(())
    }

    pub(crate) fn describe(&self) -> serde_json::Value {
        serde_json::json!({
            "id":self.name,"commands": self.commands,
            "events":self.events.iter().map(|(k,_)|k).collect::<Vec<_>>(),
            "hooks":self.hooks.keys().collect::<Vec<_>>(),
            "tests":self.tests.iter().map(|(k,_)|k).collect::<Vec<_>>(),
        })
    }

    pub(super) fn named_args(&self, name: &str, raw: &str) -> Result<Option<HostValue>> {
        let cmd = self
            .commands
            .iter()
            .find(|c| c.name == name)
            .context("unknown Lua command")?;
        if cmd.args.is_empty() {
            return Ok(None);
        }
        Ok(Some(HostValue::from_json(
            cmd.arguments(&serde_json::json!(raw))?,
        )))
    }

    pub(crate) fn validate_manifest(
        &self,
        manifest: &crate::plugin::package::PluginPackageManifest,
    ) -> Result<()> {
        for command in &manifest.activation.commands {
            ensure!(
                self.commands.iter().any(|c| c.name == *command),
                "manifest lists unavailable command {command}"
            );
        }
        Ok(())
    }

    fn register(&self, host: &mut RedHost) -> Result<()> {
        let wrap: Function = self
            .lua
            .load(
                r#"
            local report=coroutine.yield
            return function(cmd,fn)
                return function(...)
                    local value,err=fn(...)
                    report("result",cmd,value,err)
                end
            end
        "#,
            )
            .eval()?;
        for command in &self.commands {
            let run: Function = wrap.call((command.name.as_str(), command.run.clone()))?;
            if let Some(old) = host.policy().commands.get(&command.name) {
                bail!(
                    "command {} already registered by {}",
                    command.name,
                    old.callback.plugin()
                );
            }
            host.policy_mut().commands.insert(
                command.name.clone(),
                RedCommand {
                    metadata: command.metadata.clone(),
                    callback: self.function(&run, true),
                },
            );
        }
        for (event, func) in &self.events {
            self.listen(host, event.clone(), func, false)?;
        }
        for (key, func) in &self.config {
            let args = if key.is_empty() {
                vec![]
            } else {
                vec![HostValue::String(key.clone())]
            };
            host.start_request(&self.name, "GetConfig", &args, self.function(func, true))?;
        }
        Ok(())
    }

    pub(super) fn lifecycle(
        &mut self,
        hook: &str,
        input: Option<HostValue>,
        host: &mut RedHost,
    ) -> Result<HostValue> {
        let Some(func) = self.hooks.get(hook) else {
            return Ok(HostValue::Unit);
        };
        let thread = self.lua.create_thread(func.clone())?;
        let mut args = MultiValue::new();
        args.push_back(Value::Table(self.red.clone()));
        if let Some(v) = input {
            args.push_back(to_lua(&self.lua, &v)?);
        }
        self.drive(&thread, args, None, false, host)
    }

    pub(super) fn invoke(
        &mut self,
        handler: &Handler,
        values: Vec<HostValue>,
        host: &mut RedHost,
    ) -> Result<HostValue> {
        if handler.generation != self.generation {
            return Ok(HostValue::Unit);
        }
        let mut args = MultiValue::new();
        let (thread, key) = match &handler.target {
            Target::Function { function, context } => {
                if *context {
                    args.push_back(Value::Table(self.red.clone()));
                }
                for value in values {
                    args.push_back(to_lua(&self.lua, &value)?);
                }
                (self.lua.create_thread(function.clone())?, None)
            }
            Target::Task {
                thread,
                cancel,
                key,
            } => {
                if key
                    .as_ref()
                    .is_some_and(|(name, t)| self.latest.get(name) != Some(t))
                {
                    return Ok(HostValue::Unit);
                }
                if !cancel {
                    if let Some(value) = values.first() {
                        args.push_back(to_lua(&self.lua, value)?);
                    }
                }
                (thread.clone(), key.clone())
            }
        };
        host.generation = Some(Arc::downgrade(&self.lifetime));
        let result = self.drive(&thread, args, key, true, host);
        host.generation = None;
        result
    }

    fn drive(
        &mut self,
        thread: &Thread,
        mut args: MultiValue,
        mut key: Option<(String, u64)>,
        may_wait: bool,
        host: &mut RedHost,
    ) -> Result<HostValue> {
        self.instructions.store(0, Ordering::Relaxed);
        for _ in 0..8192 {
            let mut yielded: MultiValue = thread.resume(args)?;
            if thread.status() == ThreadStatus::Finished {
                if let Some((name, _)) = &key {
                    self.latest.remove(name);
                }
                let Some(v) = yielded.pop_front() else {
                    return Ok(HostValue::Unit);
                };
                if v.is_nil() {
                    if let Some(Value::Table(err)) = yielded.pop_front() {
                        let message = err.get::<String>("message")?;
                        bail!("{message}")
                    }
                }
                return from_lua(&self.lua, v);
            }
            let op = take_string(&mut yielded)?;
            let name = take_string(&mut yielded)?;
            if self.readonly {
                agent::require_readonly(&op, &name)?;
            }
            let waiting = matches!(op.as_str(), "request" | "pick" | "confirm" | "input");
            ensure!(!waiting || may_wait,"{name} cannot suspend in a lifecycle hook; pass a callback or start it in a command");
            let resume = |cancel| {
                self.handler(Target::Task {
                    thread: thread.clone(),
                    cancel,
                    key: key.clone(),
                })
            };
            if let Some(services) = &mut host.fixture {
                if op != "result" {
                    services.guard(&op, &name, &yielded)?;
                }
            }
            let value = match op.as_str() {
                "result" => {
                    let value = HostValue::to_host_json(&from_lua(
                        &self.lua,
                        yielded.pop_front().unwrap_or(Value::Nil),
                    )?);
                    if let Some(Value::Table(error)) = yielded.pop_front() {
                        let message = error.get::<String>("message")?;
                        if host.fixture.is_some() {
                            bail!("{name}: {message}")
                        }
                        host.execute(
                            &self.name,
                            "PrintWarning",
                            &[HostValue::String(format!("{name}: {message}"))],
                        )?;
                        return Ok(HostValue::Unit);
                    }
                    if let Some(cmd) = self.commands.iter().find(|c| c.name == name) {
                        cmd.check_result(&value)?;
                    }
                    if let Some(services) = &mut host.fixture {
                        services.result = Some(value);
                    }
                    HostValue::Unit
                }
                "watch_id" => {
                    // Legacy plugins choose small positive IDs. Allocate new
                    // watcher IDs from a disjoint range.
                    let handle = host.allocate_picker_handle();
                    HostValue::Int(-(handle.get() as i64))
                }
                "latest" => {
                    let id = self.supersede(&name, host)?;
                    key = Some((name, id));
                    HostValue::Unit
                }
                "listen" => {
                    let Some(Value::Function(func)) = yielded.pop_front() else {
                        bail!("event handler must be a function")
                    };
                    self.listen(host, name, &func, true)?;
                    HostValue::Unit
                }
                "helper" => {
                    let args = self.data(yielded)?;
                    match name.as_str() {
                        "update_directory" => {
                            self.execute("update_directory", &args, None, host)?
                        }
                        "status_entries" => super::neotree_status_entries(args.first())?,
                        "diff_preview" => {
                            let (preview, summary) = super::git_detail_preview(&args)?;
                            HostValue::from_json(
                                serde_json::json!({"text":preview[0].as_str(),"added":summary.added,
                                "removed":summary.removed,"total_lines":summary.total_lines,"truncated":summary.total_lines>summary.preview_lines}),
                            )
                        }
                        _ => host.call_helper(&self.name, &format!("red::{name}"), &args)?,
                    }
                }
                "request" | "start" => {
                    ensure!(
                        host.policy().pending_requests.len() < MAX_REGISTRATIONS,
                        "too many pending requests"
                    );
                    let callback = if waiting {
                        resume(false)
                    } else {
                        let Some(Value::Function(f)) = yielded.pop_back() else {
                            bail!("missing callback")
                        };
                        self.function(&f, false)
                    };
                    let args = self.data(yielded)?;
                    let id = host.start_request(&self.name, &name, &args, callback)?;
                    HostValue::Int(id.get())
                }
                "execute" | "pick" | "confirm" | "input" => {
                    let handlers = match op.as_str() {
                        "pick" | "confirm" => {
                            Some(DialogHandlers::Picker(Box::new(PickerHandlers {
                                selected: Some(resume(false)),
                                cancelled: Some(resume(true)),
                                ..PickerHandlers::default()
                            })))
                        }
                        "input" => Some(DialogHandlers::Composer(Box::new(ComposerHandlers {
                            submitted: Some(resume(false)),
                            cancelled: Some(resume(true)),
                        }))),
                        _ => self.dialog_handlers(&name, &mut yielded)?,
                    };
                    let args = self.data(yielded)?;
                    self.execute(&name, &args, handlers, host)?
                }
                _ => bail!("unexpected operation {op}"),
            };
            if waiting {
                return Ok(HostValue::Unit);
            }
            args = MultiValue::new();
            args.push_back(to_lua(&self.lua, &value)?);
        }
        bail!("too many host calls in one turn")
    }

    fn data(&self, values: MultiValue) -> Result<Vec<HostValue>> {
        ensure!(values.len() <= 32, "too many host arguments");
        values.into_iter().map(|v| from_lua(&self.lua, v)).collect()
    }

    fn dialog_handlers(
        &self,
        name: &str,
        args: &mut MultiValue,
    ) -> Result<Option<DialogHandlers<'static, 'static>>> {
        let i = match name {
            "OpenPicker" | "OpenComposer" => 3,
            "OpenConfirm" | "OpenInput" => 2,
            _ => return Ok(None),
        };
        let slot = args.get_mut(i).context("missing handler table")?;
        let Value::Table(t) = std::mem::replace(slot, Value::Nil) else {
            bail!("expected a handler table")
        };
        let callback = |field: &str| -> Result<Option<HostHandler>> {
            Ok(t.raw_get::<Option<Function>>(field)?
                .map(|f| self.function(&f, false)))
        };
        if matches!(name, "OpenPicker" | "OpenConfirm") {
            let handlers = PickerHandlers {
                selected: callback("selected")?,
                changed: callback("changed")?,
                query: callback("query")?,
                action: callback("action")?,
                cancelled: callback("cancelled")?,
            };
            ensure!(!handlers.is_empty(), "expected a picker callback");
            Ok(Some(DialogHandlers::Picker(Box::new(handlers))))
        } else {
            let handlers = ComposerHandlers {
                submitted: callback("submitted")?,
                cancelled: callback("cancelled")?,
            };
            ensure!(!handlers.is_empty(), "expected a composer callback");
            Ok(Some(DialogHandlers::Composer(Box::new(handlers))))
        }
    }
}

fn take_string(values: &mut MultiValue) -> Result<String> {
    let Some(Value::String(value)) = values.pop_front() else {
        bail!("expected a host operation name")
    };
    Ok(value.to_str()?.to_string())
}

impl Runtime {
    pub(super) fn load_lua_at(&mut self, name: &str, path: &str, src: &str) -> Result<()> {
        self.load_lua_observing(name, path, src, &mut PluginInputs::default())
    }
    pub(super) fn load_lua_observing(
        &mut self,
        name: &str,
        path: &str,
        src: &str,
        observed: &mut PluginInputs,
    ) -> Result<()> {
        let _span = crate::perf::PerfSpan::with_detail("lua:load", name);
        let inputs = Inputs::default();
        let candidate = Plugin::prepare_with(name, path, path, src, inputs.clone());
        // require() is sealed after preparation. Keep probes from rejected
        // attempts so the registry also sees a repaired or newly created file.
        observed.extend(std::mem::take(&mut *inputs.stamps.lock().unwrap()));
        let candidate = candidate?;
        if let Some((_, m)) = crate::plugin::package::external_plugin_package(path, &mut |_| {})? {
            candidate.validate_manifest(&m)?;
        }
        self.activate_prepared_lua(name, candidate)
    }

    pub(super) fn activate_prepared_lua(
        &mut self,
        name: &str,
        mut candidate: Plugin,
    ) -> Result<()> {
        let mut inner = self.inner.lock().unwrap();
        candidate.discard_sources();
        let RuntimeInner { plugins, host, .. } = &mut *inner;
        let previous = match plugins.get_mut(name) {
            Some(Instance::Husk(_)) => bail!("unload {name} before changing engines"),
            Some(Instance::Lua(vm)) => {
                host.begin_reload();
                Some(vm)
            }
            None => {
                host.begin_initial_activation();
                None
            }
        };
        let stage = (|| {
            let state = match previous {
                Some(vm) if vm.hooks.contains_key("state_export") => {
                    Some(vm.lifecycle("state_export", None, host)?)
                }
                _ => None,
            };
            host.begin_reload_replacement(name);
            host.generation = Some(Arc::downgrade(&candidate.lifetime));
            candidate.register(host)?;
            candidate.lifecycle("activate", None, host)?;
            if let Some(state) = state {
                candidate.lifecycle("state_import", Some(state), host)?;
            }
            Ok(())
        })();
        host.generation = None;
        if let Err(error) = stage {
            host.rollback_reload();
            return Err(error);
        }
        if let Some(mut old) = plugins.insert(name.to_owned(), Instance::Lua(Box::new(candidate))) {
            host.begin_reload_teardown(name);
            if let Err(e) = old.deactivate(name, host) {
                host.log(&format!("{name} teardown: {e}"));
            }
            host.stop_processes(name);
        }
        host.commit_reload();
        Ok(())
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
impl Runtime {
    pub(crate) async fn load_bundled_plugin(&mut self, name: &str) -> Result<()> {
        let path = crate::assets::bundled_plugin_specifier(&format!("{name}.lua"))
            .context("unknown bundled plugin")?;
        self.load_plugin_from_path(name, std::path::Path::new(&path))
            .await?;
        if name == "agent" {
            // The editor publishes the idle state at startup.
            let idle = crate::editor::agent_pane_host::AgentPaneHost::default().snapshot();
            self.notify("agent:pane_state", serde_json::to_value(idle)?)
                .await?;
            while crate::plugin::host::ACTION_DISPATCHER
                .try_recv_request()
                .is_some()
            {}
        }
        Ok(())
    }

    pub(super) fn lua_state(&self, name: &str) -> serde_json::Value {
        let inner = self.inner.lock().unwrap();
        let Some(Instance::Lua(p)) = inner.plugins.get(name) else {
            panic!("expected a Lua plugin")
        };
        HostValue::to_host_json(&from_lua(&p.lua, p.red.get("state").unwrap()).unwrap())
    }
}

/// Ejected Husk versions of Git and Neo-tree still call their original named
/// bridge. Route those calls to the same Lua source shipped with their successor.
pub(super) fn legacy_helper(
    slot: &mut Option<Plugin>,
    name: &str,
    function: &str,
    args: &[HostValue],
) -> Result<HostValue> {
    if slot.is_none() {
        let source = if name == "git" {
            r#"exports={commands=require("commands"),patch=require("patch"),status=require("status")}"#
        } else {
            r#"exports={path=require("path")}"#
        };
        let plugin = Plugin::prepare(name, &format!("red-bundled:///plugins/{name}.lua"), source)?;
        plugin.discard_sources();
        *slot = Some(plugin);
    }
    let vm = slot.as_mut().unwrap();
    let (module, key) = function.split_once("::").context("missing module")?;
    let f: Function = vm
        .env
        .get::<Table>("exports")?
        .get::<Table>(module)?
        .get(key)?;
    vm.instructions.store(0, Ordering::Relaxed);
    let values = args
        .iter()
        .map(|v| to_lua(&vm.lua, v))
        .collect::<Result<MultiValue>>()?;
    from_lua(&vm.lua, f.call(values)?)
}

static LUA_GENERATIONS: AtomicU64 = AtomicU64::new(1);
