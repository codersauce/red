//! Agent calls use the successfully loaded source generation, in a fresh
//! worker. The only editor input is the filtered, read-only snapshot.
use super::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as Json};

#[derive(Serialize, Deserialize)]
pub(crate) struct Invocation {
    owner: String,
    source: String,
    modules: BTreeMap<String, String>,
    command: String,
    arguments: Json,
    info: Json,
    generation: u64,
}

impl Invocation {
    pub(crate) fn run(self) -> Result<Json> {
        let source = Inputs::frozen(self.modules);
        let mut vm = Plugin::prepare_with(
            &self.owner,
            "snapshot.lua",
            "snapshot.lua",
            &self.source,
            source,
        )?;
        let cmd = vm
            .commands
            .iter()
            .find(|c| c.agent && c.name == self.command)
            .context("no agent declaration")?;
        let args = cmd.arguments(&self.arguments)?;
        let thread = vm.lua.create_thread(cmd.run.clone())?;
        let mut host = RedHost::with_dispatcher(
            Default::default(),
            Arc::new(super::super::Dispatcher::new()),
        );
        host.set_snapshot("editor_info", self.info);
        vm.readonly = true;
        let args =
            MultiValue::from_vec(vec![Value::Table(vm.red.clone()), vm.lua.to_value(&args)?]);
        let result = HostValue::to_host_json(&vm.drive(&thread, args, None, false, &mut host)?);
        vm.commands
            .iter()
            .find(|c| c.name == self.command)
            .unwrap()
            .check_result(&result)?;
        ensure!(
            result.to_string().len() <= 64 * 1024,
            "agent result exceeds 64 KiB"
        );
        Ok(
            json!({"owner":self.owner,"command":self.command,"generation":self.generation,"result":result}),
        )
    }
}

pub(super) fn require_readonly(op: &str, helper: &str) -> Result<()> {
    ensure!(
        op == "helper"
            && matches!(
                helper,
                "editor_info"
                    | "trim"
                    | "lower"
                    | "is_whitespace"
                    | "utf8_byte_to_char_index"
                    | "blend_color"
                    | "is_light_color"
                    | "document_symbol_chain"
            ),
        "read-only agent command cannot call {helper}"
    );
    Ok(())
}

impl Runtime {
    pub(crate) fn agent_commands(&self, grants: &[String]) -> Json {
        let inner = self.inner.lock().unwrap();
        let mut available = Vec::new();
        for grant in grants.iter().take(64) {
            let Some((owner, name)) = grant.split_once('/') else {
                continue;
            };
            let Some(Instance::Lua(vm)) = inner.plugins.get(owner) else {
                continue;
            };
            if let Some(cmd) = vm.commands.iter().find(|c| c.agent && c.name == name) {
                available.push(json!({"owner":owner,"command":name,"args":cmd.args,"result":cmd.result,
                    "description":cmd.metadata.description,"generation":vm.generation,"effect":"read_only"}));
            }
        }
        json!(available)
    }

    pub(crate) fn agent_invocation(
        &self,
        grants: &[String],
        owner: &str,
        name: &str,
        args: Json,
        info: Json,
    ) -> Result<Invocation> {
        ensure!(
            grants.contains(&format!("{owner}/{name}")),
            "plugin command has no user grant"
        );
        let inner = self.inner.lock().unwrap();
        let Some(Instance::Lua(vm)) = inner.plugins.get(owner) else {
            bail!("plugin is not active")
        };
        let cmd = vm
            .commands
            .iter()
            .find(|c| c.name == name && c.agent)
            .context("command has no agent declaration")?;
        let arguments = cmd.arguments(&args)?;
        let modules = vm.sources.modules.lock().unwrap().clone();
        Ok(Invocation {
            owner: owner.into(),
            command: name.into(),
            arguments,
            info,
            generation: vm.generation,
            modules,
            source: vm.entry_source.clone(),
        })
    }

    pub(crate) fn is_active_generation(&self, name: &str, id: u64) -> bool {
        matches!(self.inner.lock().unwrap().plugins.get(name),Some(Instance::Lua(vm)) if vm.generation==id)
    }
}
