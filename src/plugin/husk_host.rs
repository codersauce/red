//! Red’s native module and replacement policy. Each prepared instance owns
//! its script heap. All invocations borrow the editor’s one mutable host.
use super::*;
use husk::{FunctionDescriptor, ParameterDescriptor, TypeDescriptor};
use husk_ast::{ExternItemKind, ModItemKind};

fn host_type(ty: &husk_ast::TypeExpr) -> anyhow::Result<TypeDescriptor> {
    if ty.to_string() == "JsValue" {
        Ok(TypeDescriptor::Named("JsValue".into()))
    } else {
        husk_package::host_type_descriptor(ty)
    }
}

fn red_module(profile: SemanticProfile) -> anyhow::Result<NativeModule<RedHost>> {
    let mut builder = NativeModule::builder("red");
    for item in &red_host_ast(profile).items {
        let ItemKind::ExternBlock { items, .. } = &item.kind else {
            continue;
        };
        for module in items {
            let ExternItemKind::Mod { items, binding, .. } = &module.kind else {
                continue;
            };
            if binding.name != "red" {
                continue;
            }
            for function in items {
                let ModItemKind::Fn {
                    name,
                    params,
                    ret_type,
                } = &function.kind;
                let params = params
                    .iter()
                    .map(|p| {
                        Ok(ParameterDescriptor::new(
                            p.name.name.clone(),
                            host_type(&p.ty)?,
                        )?)
                    })
                    .collect::<anyhow::Result<Vec<_>>>()?;
                let result = ret_type
                    .as_ref()
                    .map(host_type)
                    .transpose()?
                    .unwrap_or(TypeDescriptor::Unit);
                let descriptor = FunctionDescriptor::new(&name.name, params, result)?;
                let path = format!("red::{}", name.name);
                builder = builder.borrowing_function(
                    descriptor,
                    move |host: &mut RedHost, functions, args| {
                        host.dispatch(profile, functions, &path, args)
                    },
                );
            }
        }
    }
    builder.build()
}

pub(super) fn plugin_engine(
    profile: SemanticProfile,
    checked: bool,
) -> anyhow::Result<Engine<RedHost>> {
    type Cached = OnceLock<Result<Engine<RedHost>, String>>;
    static LEGACY: [Cached; 2] = [const { OnceLock::new() }; 2];
    static NATIVE: [Cached; 2] = [const { OnceLock::new() }; 2];
    let cache = match profile {
        SemanticProfile::Native => &NATIVE,
        SemanticProfile::LegacyJavaScript => &LEGACY,
    };
    cache[usize::from(checked)]
        .get_or_init(|| {
            (|| {
                Engine::builder()
                    .register_module(red_module(profile)?.with_legacy_fallback())?
                    .compile_options(compile_options(profile, checked))
                    .limits(Limits {
                        max_source_bytes: usize::MAX,
                        instructions_per_call: PLUGIN_INSTRUCTION_BUDGET,
                        ..Limits::default()
                    })
                    .preserve_record(RedHost::preserves_nominal_record)
                    .logger(RedHost::log)
                    .build()
            })()
            .map_err(|e| e.to_string())
        })
        .as_ref()
        .cloned()
        .map_err(|e| anyhow::anyhow!("{e}"))
}

fn hook(calls: &Calls<'_, RedHost>, host: &RedHost, name: &str, role: &str) -> Option<FunctionRef> {
    host.lifecycle_callback(name, role)
        .or_else(|| calls.function(role))
}

pub(super) fn invoke_hook(
    calls: &mut Calls<'_, RedHost>,
    host: &mut RedHost,
    name: &str,
    role: &str,
    args: Vec<Value>,
) -> anyhow::Result<Value> {
    if let Some(f) = hook(calls, host, name, role) {
        calls.invoke(host, &f, args)
    } else {
        Ok(Value::Null)
    }
}

fn initialize(
    calls: &mut Calls<'_, RedHost>,
    host: &mut RedHost,
    name: &str,
) -> anyhow::Result<()> {
    host.begin_reload_replacement(name);
    for function in calls.annotations()? {
        host.register_annotated_function(name, &function)?;
    }
    for callback in host.pre_activation_callbacks(name) {
        let value = calls.invoke(host, &callback, vec![])?;
        host.complete_pre_activation_callback(name, &callback, calls.retain_value(value)?)?;
    }
    invoke_hook(calls, host, name, "activate", vec![]).map(drop)
}

pub(super) fn activate(
    inner: &mut RuntimeInner,
    name: &str,
    prepared: PreparedPlugin,
) -> anyhow::Result<()> {
    let mut instance = prepared.engine.prepare(name, prepared.program)?;
    let host = &mut inner.host;
    let previous = match inner.plugins.get(name) {
        Some(Instance::Lua(_)) => anyhow::bail!("unload {name} before changing engines"),
        Some(Instance::Husk(p)) => Some(p),
        None => None,
    };
    if previous.is_some() {
        host.begin_reload();
    } else {
        host.begin_initial_activation();
    }
    host.staged_policy
        .as_mut()
        .expect("staging is active")
        .payload_schemas
        .insert(name.to_owned(), Arc::new(prepared.payload_schema));

    let mut calls = instance.calls();
    let result = if let Some(previous) = previous {
        previous.with_snapshot(|mut previous| {
            let deactivate = hook(&previous, host, name, "deactivate");
            let state = invoke_hook(&mut previous, host, name, "state_export", vec![])?;
            initialize(&mut calls, host, name)?;
            if let Some(import) = hook(&calls, host, name, "state_import") {
                anyhow::ensure!(
                    !state.contains_function(),
                    "cannot import a function from a previous plugin generation"
                );
                calls.invoke(host, &import, vec![state])?;
            }
            host.begin_reload_teardown(name);
            if let Some(callback) = deactivate {
                previous.invoke(host, &callback, vec![])?;
            }
            host.stop_companion(name);
            Ok(())
        })
    } else {
        initialize(&mut calls, host, name)
    };
    if let Err(error) = result {
        host.rollback_reload();
        return Err(error);
    }
    inner
        .plugins
        .insert(name.to_owned(), Instance::Husk(Box::new(instance)));
    host.commit_reload();
    Ok(())
}

#[cfg(test)]
impl RedHost {
    pub(super) fn test_call(&mut self, path: &str, args: &[Value]) -> anyhow::Result<Value> {
        let params = (0..args.len()).map(|i| format!("v{i}")).collect::<Vec<_>>();
        let args_decl = params
            .iter()
            .map(|p| format!("{p}:Json"))
            .collect::<Vec<_>>()
            .join(",");
        let engine = plugin_engine(SemanticProfile::LegacyJavaScript, false)?;
        let code = format!("fn probe({args_decl}) {{ {path}({}) }}", params.join(","));
        let module = engine.compile_source("test", "test.hk", &code)?;
        let mut instance = engine.prepare("test", module)?;
        let mut calls = instance.calls();
        let function = calls.function("probe").unwrap();
        calls.invoke(self, &function, args.to_vec())
    }
}
